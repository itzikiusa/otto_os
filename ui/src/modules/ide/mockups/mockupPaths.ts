/** Logical paths inside a ZIP. A link must identify a real member in the
 * manifest. It can never name a sibling scratch file, a URL or an API path. */
export interface Destination { entry: string; fragment: string }

export function memberLink(current: string, raw: string, members: ReadonlySet<string>): Destination | null {
  const ref = raw.trim();
  if (!ref || ref.length > 4096 || /^(?:[a-z][\w+.-]*:|\/\/)/i.test(ref) || /[\\\p{Cc}]/u.test(ref)) return null;
  const hash = ref.indexOf('#');
  const path = (hash < 0 ? ref : ref.slice(0, hash)).split('?')[0];
  let fragment = '';
  try {
    if (hash >= 0) fragment = decodeURIComponent(ref.slice(hash + 1));
    if (fragment.length > 500 || /\p{Cc}/u.test(fragment)) return null;
    if (!path) return members.has(current) ? { entry: current, fragment } : null;
    const parts = path.startsWith('/') ? [] : current.split('/').slice(0, -1);
    for (const rawPart of path.split('/')) {
      const part = decodeURIComponent(rawPart);
      if (!part || part === '.') continue;
      if (/[\/\\:\p{Cc}]/u.test(part)) return null;
      if (part === '..') {
        if (!parts.length) return null;
        parts.pop();
      } else parts.push(part);
    }
    const entry = parts.join('/');
    const candidates = [entry, ...['index.html', 'index.htm'].map(name => [...parts, name].join('/'))];
    // A folder selected by the browser commonly wraps every path. Rooted
    // references inside that single enclosing folder still work.
    if (path.startsWith('/') && current.includes('/')) {
      const folder = current.split('/')[0] + '/';
      if ([...members].every(m => m.startsWith(folder))) candidates.push(...candidates.map(name => folder + name));
    }
    const found = candidates.find(name => name && members.has(name));
    return found ? { entry: found, fragment } : null;
  } catch { return null; }
}

export interface FolderListing {
  folders: string[];
  items: string[];
}

/** A folder is just a prefix. Search covers the entire archive. */
export function contents(members: string[], prefix: string, query: string): FolderListing {
  const q = query.trim().toLowerCase();
  const folders = new Set<string>();
  const items: string[] = [];
  for (const entry of members) {
    if (q) {
      if (entry.toLowerCase().includes(q)) items.push(entry);
    } else if (entry.startsWith(prefix)) {
      const tail = entry.slice(prefix.length);
      const slash = tail.indexOf('/');
      if (slash >= 0) folders.add(prefix + tail.slice(0, slash + 1));
      else items.push(entry);
    }
  }
  return { folders: [...folders].sort(), items };
}

export const parentFolder = (member: string) => member.slice(0, member.lastIndexOf('/') + 1);
export function commonFolder(files: string[]): string {
  let root = parentFolder(files[0] || '');
  for (const f of files) {
    while (root && !f.startsWith(root)) root = parentFolder(root.slice(0, -1));
  }
  return root;
}

export function mediaType(path: string): string {
  const mime: Record<string, string> = {
    jpg: 'image/jpeg', jpeg: 'image/jpeg', png: 'image/png', avif: 'image/avif', gif: 'image/gif',
    webp: 'image/webp', bmp: 'image/bmp', ico: 'image/x-icon', svg: 'image/svg+xml',
    woff: 'font/woff', woff2: 'font/woff2', ttf: 'font/ttf', otf: 'font/otf',
  };
  return mime[path.split('.').pop()?.toLowerCase() || ''] || 'application/octet-stream';
}
