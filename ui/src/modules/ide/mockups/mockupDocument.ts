// Parse detached from the browser. Even a hostile image or stylesheet cannot
// request anything while we resolve ZIP-local resources. The result is sent
// only to the opaque, CSP-restricted /file-preview.html frame.
import { defaultTreeAdapter as tree, parse, parseFragment, serializeOuter, type DefaultTreeAdapterTypes as T } from 'parse5';
import type { ScratchMockup } from '../../../lib/api/types';
import { fontFile, imageFile } from '../../../lib/scratches/mockupFiles';
import { mediaType, memberLink } from './mockupPaths';
import bridge from './mockupBridge.js?raw';

type Element = T.Element;
const attr = (e: Element, name: string) => e.attrs.find(a => a.name === name)?.value ?? '';
const remove = (e: Element, name: string) => { e.attrs = e.attrs.filter(a => a.name !== name); };
const set = (e: Element, name: string, value: string) => {
  remove(e, name);
  e.attrs.push({ name, value });
};
function dataUrl(data: Blob, name: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error('Couldn’t load ' + name));
    reader.readAsDataURL(data.slice(0, data.size, mediaType(name)));
  });
}

async function substitute(text: string, re: RegExp, expand: (m: RegExpMatchArray) => Promise<string>): Promise<string> {
  const out: string[] = [];
  let pos = 0;
  for (const m of text.matchAll(re)) {
    out.push(text.slice(pos, m.index), await expand(m));
    pos = m.index! + m[0].length;
  }
  return out.join('') + text.slice(pos);
}

export async function renderMockup(
  source: string, manifest: ScratchMockup, entry: string, scripts: boolean,
  load: (path: string) => Promise<Blob>, nonce: string,
): Promise<{ document: string; missing: string[]; hasScripts: boolean }> {
  const members = new Set([...manifest.pages, ...manifest.assets]);
  const missing = new Set<string>();
  const cached = new Map<string, Promise<string>>();
  const get = (path: string, encoded: boolean) => {
    if (!cached.has(path)) cached.set(path, load(path).then(data => encoded ? dataUrl(data, path) : data.text()));
    return cached.get(path)!;
  };
  // A small image can occur hundreds of times. Bound the resulting document
  // as well as the stored archive, including recursive @imports.
  let remaining = 96 * 1024 * 1024;
  let operations = 0;
  function allocate(n: number) {
    remaining -= n;
    if (remaining < 0 || ++operations > 8000) throw new Error('This page embeds too many resources. Use smaller images or fewer repeated assets.');
  }
  function locate(from: string, url: string, allowed: (name: string) => boolean) {
    const found = memberLink(from, url, members);
    if (found && allowed(found.entry)) return found;
    if (url.trim() && missing.size < 100) missing.add(url.slice(0, 120));
    return null;
  }
  async function resource(from: string, url: string): Promise<string> {
    if (!url || url.startsWith('#') || /^data:/i.test(url)) return url;
    const hit = locate(from, url, name => imageFile(name) || fontFile(name));
    if (!hit) return '';
    const data = await get(hit.entry, true);
    allocate(data.length);
    return data + (hit.fragment ? '#' + encodeURIComponent(hit.fragment) : '');
  }
  async function stylesheet(css: string, from: string, seen: string[]): Promise<string> {
    allocate(css.length);
    const urls = await substitute(css, /url\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*))\s*\)/gi, async m => {
      const url = (m[1] ?? m[2] ?? m[3]).trim();
      if (/\.css(?:[?#]|$)/i.test(url) || /^data:/i.test(url) || url.startsWith('#')) return m[0];
      return `url("${await resource(from, url)}")`;
    });
    return substitute(urls, /@import\s+(?:url\(\s*)?(?:"([^"]+)"|'([^']+)'|([^)\s;]+))\s*\)?\s*([^;]*);/gi, async m => {
      const hit = locate(from, m[1] ?? m[2] ?? m[3], name => /\.css$/i.test(name));
      if (!hit || seen.includes(hit.entry) || seen.length >= 6) return '';
      const text = await stylesheet(await get(hit.entry, false), hit.entry, [...seen, hit.entry]);
      return m[4] ? `@media ${m[4]} {${text}}` : text;
    });
  }

  const doc = parse(source);
  const tasks: Array<() => Promise<void>> = [];
  let hasScripts = false;
  const nodes: T.Node[] = [doc];
  while (nodes.length) {
    const el = nodes.pop()!;
    if ('childNodes' in el) nodes.push(...el.childNodes);
    if (!('tagName' in el)) continue;
    const tag = el.tagName;
    if (tag === 'head') el.attrs = [];
    if (['iframe', 'object', 'embed', 'base', 'frame'].includes(tag) ||
      (tag === 'meta' && attr(el, 'http-equiv'))) {
      tree.detachNode(el);
      continue;
    }
    el.attrs = el.attrs.filter(a => {
      if (a.name.startsWith('on')) { hasScripts = true; return scripts; }
      return !['nonce', 'ping', 'formaction', 'target', 'download', 'autofocus', 'action'].includes(a.name);
    });
    const text = () => el.childNodes.map(n => 'value' in n ? n.value : '').join('');
    const replaceText = (value: string) => {
      el.childNodes = [];
      tree.insertText(el, value);
    };
    if (tag === 'script') {
      if (/^(?:application\/(?:ld\+)?json|text\/plain)$/i.test(attr(el, 'type'))) continue;
      hasScripts = true;
      if (!scripts) { tree.detachNode(el); continue; }
      const url = attr(el, 'src') || attr(el, 'href');
      if (url) {
        const hit = locate(entry, url, name => /\.m?js$/i.test(name));
        if (!hit) { tree.detachNode(el); continue; }
        remove(el, 'src');
        remove(el, 'href');
        tasks.push(async () => {
          const js = await get(hit.entry, false);
          allocate(js.length);
          const compiled = js.replace(/<\/script/gi, '<\\/script');
          const deferred = el.attrs.some(a => a.name === 'defer') && attr(el, 'type') !== 'module';
          replaceText(deferred ? `document.addEventListener("DOMContentLoaded", () => {\n${compiled}\n}, {once:true})` : compiled);
        });
      }
    } else if (tag === 'link') {
      if (!attr(el, 'rel').toLowerCase().split(/\s+/).includes('stylesheet')) { tree.detachNode(el); continue; }
      const hit = locate(entry, attr(el, 'href'), name => /\.css$/i.test(name));
      if (!hit) { tree.detachNode(el); continue; }
      el.nodeName = el.tagName = 'style';
      el.attrs = el.attrs.filter(a => a.name === 'media');
      tasks.push(async () => replaceText((await stylesheet(await get(hit.entry, false), hit.entry, [hit.entry])).replace(/<\/style/gi, '<\\/style')));
    } else if (tag === 'style') {
      tasks.push(async () => replaceText((await stylesheet(text(), entry, [])).replace(/<\/style/gi, '<\\/style')));
    } else if (tag === 'a' || tag === 'area') {
      const href = attr(el, 'href');
      if (href && !href.startsWith('#')) {
        set(el, 'data-otto-link', href);
        set(el, 'href', '#');
      }
    }
    for (const a of el.attrs) {
      if (a.name === 'style') tasks.push(async () => { a.value = await stylesheet(a.value, entry, []); });
      if (a.name === 'src' || a.name === 'poster' || (a.name === 'href' && ['image', 'use'].includes(tag))) {
        tasks.push(async () => { a.value = await resource(entry, a.value); });
      }
      if (a.name === 'srcset' && !a.value.includes('data:')) {
        tasks.push(async () => {
          const variants: string[] = [];
          for (const v of a.value.split(',')) {
            const [path, ...descriptor] = v.trim().split(/\s+/);
            const url = await resource(entry, path);
            if (url) variants.push([url, ...descriptor].join(' '));
          }
          a.value = variants.join(', ');
        });
      }
    }
  }
  // Don't starve editor and comment requests on the same host.
  let next = 0;
  await Promise.all(Array.from({ length: Math.min(tasks.length, 3) }, async () => {
    while (next < tasks.length) await tasks[next++]();
  }));

  const policy = `default-src 'none'; script-src ${scripts ? "'unsafe-inline'" : "'nonce-" + nonce + "'"}; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'`;
  const header = `<meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${policy}"><script nonce="${nonce}">${bridge}</script>`;
  // Insert at the very start of the trusted head, before any page bytes.
  const root = doc.childNodes.find((n): n is Element => 'tagName' in n && n.tagName === 'html');
  const head = root?.childNodes.find((n): n is Element => 'tagName' in n && n.tagName === 'head');
  if (!root || !head) throw new Error('Couldn’t read this HTML page.');
  const controls = parseFragment(head, header, {}).childNodes;
  for (const node of controls) node.parentNode = head;
  head.childNodes.unshift(...controls);
  return { document: '<!doctype html>' + serializeOuter(root), missing: [...missing], hasScripts };
}
