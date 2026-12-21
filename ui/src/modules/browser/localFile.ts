export type FileInput = string | File;
export type LocalDocument = { name: string; text: string; kind: 'HTML' | 'Markdown' | 'JSON' | 'Text'; warning?: string; formatted?: string };

export function localPath(address: string): string {
  if (/^\/(?!\/)/.test(address)) return address;
  if (!/^file:\/\//i.test(address)) throw new Error('Enter an absolute path or local file URL.');
  let url: URL;
  try { url = new URL(address); } catch { throw new Error('Enter an absolute path or local file URL.'); }
  if (url.hostname || url.search || url.pathname.startsWith('//')) throw new Error('Choose a local file on this computer.');
  let path: string;
  try { path = decodeURIComponent(url.pathname); } catch { throw new Error('Enter a local file path.'); }
  if (!/^\/(?!\/)/.test(path) || path.includes('\0')) throw new Error('Enter a local file path.');
  return path;
}

export function localName(address: string): string {
  const path = localPath(address);
  return path.split('/').pop() || path;
}

export async function readFileInput(input: FileInput, readPath: (address: string) => Promise<string>): Promise<LocalDocument> {
  const name = typeof input === 'string' ? localName(input) : input.name;
  let text: string;
  if (typeof input === 'string') {
    text = await readPath(input);
  } else {
    if (input.size > 16 * 1024 * 1024) throw new Error('This file exceeds the 16 MiB preview limit.');
    const data = await input.arrayBuffer();
    try { text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(data); }
    catch { throw new Error('Choose a UTF-8 text file for preview.'); }
  }
  if (text.includes('\0')) throw new Error('Choose a UTF-8 text file for preview.');
  if (/\.html?$/i.test(name)) return { name, text, kind: 'HTML' };
  if (/\.(?:md|markdown|mdown)$/i.test(name)) return { name, text, kind: 'Markdown' };
  if (/\.json$/i.test(name)) {
    const { prettySource, validJson } = await import('../../lib/database/blob-text.ts');
    if (!validJson(text)) return { name, text, kind: 'JSON', warning: 'Invalid JSON. Showing the original source.' };
    const formatted = prettySource(text);
    return formatted === null ? { name, text, kind: 'JSON', warning: 'Too large or deeply nested to indent. Showing source.' }
      : { name, text, kind: 'JSON', formatted };
  }
  return { name, text, kind: 'Text' };
}

// An opaque frame keeps file markup outside Otto's DOM. The initial CSP only
// permits inline styles and embedded images. No sibling files or external assets.
// When `scripts` is true and `cspReportToken` is given, injects a lightweight
// `securitypolicyviolation` reporter tagged with the current frame token so
// `LocalFileView` / `LocalPreviewInspector` can observe real runtime CSP blocks
// without ever leaking stale violations from previous frames (OT-23.21).
export function frameDocument(
  content: string,
  scripts: boolean,
  markdown: boolean,
  scheme: 'light' | 'dark' | 'auto' = 'auto',
  cspReportToken?: string,
): string {
  const csp = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'; " +
    (scripts ? "script-src 'unsafe-inline'" : "script-src 'none'");
  const cs = scheme === 'auto' ? 'light dark' : scheme;
  const metaScheme = markdown ? '<meta name="color-scheme" content="' + cs + '">' : '';
  const style = markdown
    ? 'body{color-scheme:' + cs + ';background:Canvas;color:CanvasText;font:16px/1.65 system-ui;max-width:78ch;margin:1.25rem auto;padding:0 1rem;overflow-wrap:anywhere}pre{max-width:100%;overflow:auto;padding:.85em;border:1px solid GrayText;border-radius:8px;box-sizing:border-box}code{overflow-wrap:anywhere}table{display:block;max-width:100%;overflow-x:auto;border-collapse:collapse}th{white-space:nowrap}th,td{padding:.4em .6em;border:1px solid GrayText;overflow-wrap:break-word}img{max-width:100%;height:auto}'
    : 'body{font-family:system-ui;overflow-wrap:anywhere}';
  const cspReporter = scripts && cspReportToken
    ? '<script>(function(){var T=' + JSON.stringify(cspReportToken) + ';document.addEventListener("securitypolicyviolation",function(e){try{window.parent.postMessage({ottoPreviewCsp:T,blockedUri:String(e.blockedURI||""),effectiveDirective:String(e.effectiveDirective||e.violatedDirective||"CSP")},"*");}catch(_){}});})();</script>'
    : '';
  return '<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">' +
    metaScheme + '<meta http-equiv="Content-Security-Policy" content="' + csp +
    '"><meta name="referrer" content="no-referrer"><style>' + style + '</style>' +
    cspReporter +
    content.replace(/<meta\b[^>]*http-equiv\s*=\s*["\x27]?refresh\b[^>]*>/gi, '');
}
