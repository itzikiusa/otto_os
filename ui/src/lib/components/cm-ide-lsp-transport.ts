// Closing a pooled client's WebSocket transport without the close event that would
// read as a dropped server, plus a lightweight per-(root, lang) transport state
// registry so semantic fallback diagnostics never race a connecting LSP socket.

export type LspTransportState = 'idle' | 'connecting' | 'ready' | 'unavailable';

const transportStates = new Map<string, LspTransportState>();
const transportListeners = new Map<string, Set<(state: LspTransportState) => void>>();

function normRoot(rootPath: string): string {
  return rootPath.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
}

function stateKey(rootPath: string, lang: string): string {
  return `${lang.toLowerCase()}::${normRoot(rootPath)}`;
}

export function getLspTransportState(rootPath: string | null | undefined, lang: string | null | undefined): LspTransportState {
  if (!rootPath || !lang) return 'idle';
  return transportStates.get(stateKey(rootPath, lang)) ?? 'idle';
}

export function setLspTransportState(rootPath: string | null | undefined, lang: string | null | undefined, state: LspTransportState): void {
  if (!rootPath || !lang) return;
  const k = stateKey(rootPath, lang);
  const prev = transportStates.get(k) ?? 'idle';
  if (state === 'idle') transportStates.delete(k);
  else transportStates.set(k, state);
  if (prev === state) return;
  const subs = transportListeners.get(k);
  if (subs?.size) {
    for (const fn of [...subs]) fn(state);
  }
}

export function onLspTransportStateChange(
  rootPath: string,
  lang: string,
  listener: (state: LspTransportState) => void,
): () => void {
  const k = stateKey(rootPath, lang);
  let set = transportListeners.get(k);
  if (!set) {
    set = new Set();
    transportListeners.set(k, set);
  }
  set.add(listener);
  return () => {
    set?.delete(listener);
    if (set && set.size === 0) transportListeners.delete(k);
  };
}

export function setLspTransportStates(
  roots: ReadonlyArray<string | null | undefined>,
  lang: string | null | undefined,
  state: LspTransportState,
): void {
  if (!lang) return;
  const seen = new Set<string>();
  for (const r of roots) {
    if (!r) continue;
    const norm = normRoot(r);
    if (seen.has(norm)) continue;
    seen.add(norm);
    setLspTransportState(norm, lang, state);
  }
}

export function isAnyLspRootConnecting(
  roots: ReadonlyArray<string | null | undefined>,
  lang: string | null | undefined,
): boolean {
  if (!lang) return false;
  for (const r of roots) {
    if (r && getLspTransportState(r, lang) === 'connecting') return true;
  }
  return false;
}

export function watchLspConnecting(
  roots: ReadonlyArray<string | null | undefined>,
  lang: string | null | undefined,
  onReady: () => void,
  onFallback: () => void,
): (() => void) | null {
  if (!lang) return null;
  const unique: string[] = [];
  const seen = new Set<string>();
  for (const r of roots) {
    if (!r) continue;
    const norm = normRoot(r);
    if (!seen.has(norm)) { seen.add(norm); unique.push(norm); }
  }
  if (!unique.length) return null;
  let active = true;
  const unsubs: Array<() => void> = [];
  const dispose = () => {
    if (!active) return;
    active = false;
    for (const u of unsubs) u();
  };
  const onState = (next: LspTransportState) => {
    if (!active) return;
    if (next === 'ready') { dispose(); onReady(); }
    else if (next === 'unavailable' || next === 'idle') { dispose(); onFallback(); }
  };
  for (const r of unique) unsubs.push(onLspTransportStateChange(r, lang, onState));
  return dispose;
}

export function clearLspTransportStates(rootPath?: string): void {
  if (!rootPath) {
    for (const k of [...transportStates.keys()]) {
      const idx = k.indexOf('::');
      if (idx > 0) setLspTransportState(k.slice(idx + 2), k.slice(0, idx), 'idle');
    }
    return;
  }
  const norm = normRoot(rootPath);
  for (const k of [...transportStates.keys()]) {
    const idx = k.indexOf('::');
    if (idx <= 0) continue;
    const r = k.slice(idx + 2);
    if (r === norm || r.startsWith(`${norm}/`)) {
      setLspTransportState(r, k.slice(0, idx), 'idle');
    }
  }
}

/** Detach the socket's handlers, close it as `idle`, then the transport; never throws. */
export function closeTransportSilently(transport: { close(): void }): void {
  const internal = transport as unknown as { closed?: boolean; socket?: WebSocket | null };
  internal.closed = true;
  const ws = internal.socket;
  if (ws) {
    ws.onopen = null;
    ws.onclose = null;
    ws.onerror = null;
    ws.onmessage = null;
    try {
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
        ws.close(1000, 'idle');
      }
    } catch {
      /* ignore */
    }
  }
  try {
    transport.close();
  } catch {
    /* ignore */
  }
}
