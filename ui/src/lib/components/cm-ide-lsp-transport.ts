// Closing a pooled client's WebSocket transport without the close event that would
// read as a dropped server (split out of cm-ide-lsp.ts).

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
