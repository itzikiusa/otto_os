import { splitMessageUrl } from '../../api/messageShape';

// Never use the raw address as a title, including while the URL is only
// partially typed. Keep environment placeholders unresolved.
type Tab = { method: string; kind: string; url: string; name: string };

/** A saved message is addressed by its connection's id, which says nothing. */
const ID = /^[0-9A-HJKMNP-TV-Z]{26}$/i;

function destination(raw: string) {
  const message = splitMessageUrl(raw.trim());
  if (message) return { host: ID.test(message.connection) ? '' : message.connection, path: message.destination };
  const address = raw.trim().split(/[?#]/, 1)[0];
  if (!address) return { host: '', path: '' };
  try {
    const url = new URL(address);
    if (url.host) return { host: url.host, path: url.pathname || '/' };
  } catch { /* relative path, environment placeholder or incomplete URL */ }
  const local = address.replace(/^(?:[a-z][\w+.-]*:)?\/\//i, '');
  const slash = local.indexOf('/');
  const candidate = (slash === -1 ? local : local.slice(0, slash)).split('@').at(-1) ?? '';
  // An incomplete user:password pair is not a hostname.
  const host = /^(?:[\w.-]|\{\{[\w.-]+\}\})+(?::\d+)?$/.test(candidate) ? candidate : '';
  const path = slash === -1 ? '/' : local.slice(slash);
  return { host, path };
}

export function requestAddress(url: string): string {
  const { host, path } = destination(url);
  return host && path && !path.startsWith('/') ? `${host} · ${path}` : host + path;
}

/** Resolve collisions once for all open tabs. The prompt and compact strip
 * share the same name even if the user gave two requests identical names. */
export function requestLabels(tabs: readonly Tab[]) {
  const first = new Map<string, string>();
  const ambiguous = new Set<string>();
  const parts = tabs.map(t => {
    const method = t.kind === 'grpc' ? 'gRPC' : t.kind === 'websocket' ? 'WS' : t.method;
    const { path, host } = destination(t.url);
    const key = method + ' ' + path;
    if (!first.has(key)) first.set(key, host);
    else if (first.get(key) !== host) ambiguous.add(key);
    const name = (t.name ?? '').trim().split(/[?#]/, 1)[0].replace(/(?:[^\s/]+)@/g, '');
    return { method, path, host, key, name };
  });
  return parts.map(({ method, path, host, key, name }) => {
    const destination = ambiguous.has(key) ? host : '';
    const requestName = path && name !== key ? name : '';
    const title = path ? [requestName, key, destination].filter(Boolean).join(' · ') : name || 'New Request';
    return { method, path: path || title, destination, title, requestName };
  });
}
