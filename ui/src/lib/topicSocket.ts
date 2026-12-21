import { safeJsonParse } from './safeJson.ts';
// A lean, topic-filtered `/ws/events` socket for the hidden always-alive
// windows (the menu-bar tray). The main window's EventsClient
// (events.svelte.ts) drags every event-fed store into its bundle and
// registers the document for agent UI control; the tray needs neither — it
// needs a handful of event types to keep its glyph live. It sends
// `{"type":"subscribe","topics":[…]}` (ws.md) so the daemon drops every other
// event before authorizing/serializing it, and feeds a `LiveRegistry` that
// `liveQuery` consumes. Reconnects with backoff; a reconnect (or a changed
// daemon `boot_id`, or a lag `resync` frame) resyncs the registry.

import { api, resumeAltLoopback, setAltLoopbackBase, suspendAltLoopback, wsConnect } from './api/client';
import type { MetaResp } from './api/types';
import { LiveRegistry, type LiveEvent } from './live';
import {
  resolveEmbeddedClientVersion,
  wsReliability,
  WsReliabilityTracker,
  type ObservedWsFrame,
} from './wsReliability';
import { startViewMemorySamples } from './viewMemorySamples';
import { getBoundRemoteTransport } from './remoteTransportBinding';

export class TopicSocket {
  readonly registry = new LiveRegistry();
  readonly reliability = new WsReliabilityTracker({ clientVersion: resolveEmbeddedClientVersion() });
  private sock: WebSocket | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private stopViewSamples?: () => void;
  private backoff = 1000;
  private stopped = true;
  private everConnected = false;
  private bootId: string | null = null;

  constructor(private readonly topics: readonly string[]) {}

  /** Request a fresh live diagnostics snapshot (CPU split, view memory, upgrade
   *  latency, storage split, reconnect timings) from the daemon (OT-38.21..28). */
  requestDiagnosticsSnapshot(): void {
    this.sendControl({ type: 'diagnostics_snapshot' });
  }

  private sendControl(frame: Record<string, unknown>): void {
    if (this.sock?.readyState !== WebSocket.OPEN) return;
    try {
      const transport = getBoundRemoteTransport();
      const outgoing = transport && (transport.guard.activeIdentity || transport.guard.requiresReselection)
        ? transport.prepareWsSend(frame)
        : frame;
      this.sock.send(JSON.stringify(outgoing));
    } catch {
      /* blocked by machine mismatch or closing */
    }
  }

  start(): void {
    if (!this.stopped) return;
    this.stopped = false;
    this.connect();
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.stopViewSamples?.();
    this.stopViewSamples = undefined;
    const s = this.sock;
    this.sock = null;
    if (s) {
      s.onopen = s.onclose = s.onmessage = s.onerror = null;
      s.close();
    }
    this.registry.setConnected(false);
  }

  private connect(): void {
    if (this.stopped) return;
    let s: WebSocket;
    try {
      const qs = this.reliability.buildHandshakeQuery();
      s = wsConnect(qs ? `/ws/events?${qs}` : '/ws/events');
    } catch {
      this.scheduleReconnect();
      return;
    }
    this.sock = s;
    s.onopen = () => {
      this.backoff = 1000;
      this.sendControl(this.reliability.buildSubscribePayload(this.topics) as unknown as Record<string, unknown>);
      this.stopViewSamples?.();
      this.stopViewSamples = startViewMemorySamples('otto-tray', (frame) => this.sendControl({ ...frame }));
      const reconnected = this.everConnected;
      this.everConnected = true;
      this.registry.setConnected(true);
      if (reconnected) {
        // The daemon answers again: probe the (suspended) alias host now.
        resumeAltLoopback();
        this.registry.resync();
      }
    };
    s.onmessage = (ev: MessageEvent) => {
      if (typeof ev.data !== 'string') return;
      const data = safeJsonParse<LiveEvent | null>(typeof ev.data === 'string' ? ev.data : null, null);
      if (!data) return;
      const action = this.reliability.observeFrame(data as ObservedWsFrame);
      if (action.kind === 'duplicate') return;
      if (action.kind === 'version_mismatch' || action.kind === 'diagnostics_snapshot') {
        wsReliability.observeFrame(data as ObservedWsFrame);
        return;
      }
      if (action.kind === 'reconnect_timing') return;
      if (action.kind === 'resync' || data?.type === 'resync') {
        this.registry.resync();
      } else if (data?.type === 'subscribe_ack') {
        const boot = typeof data.boot_id === 'string' ? data.boot_id : null;
        // OT-38.25: boot_id change already reset reliability cursor in observeFrame;
        // also keep local bootId synchronized and trigger full snapshot resync.
        const changed = Boolean(action.kind === 'subscribe_ack' && action.bootChanged)
          || Boolean(boot && this.bootId && boot !== this.bootId);
        if (boot) this.bootId = boot;
        if (changed) {
          this.registry.resync();
          void api
            .get<MetaResp>('/meta')
            .then((m) => setAltLoopbackBase(m.alt_loopback_base))
            .catch(() => {});
        }
      } else if (typeof data?.type === 'string') {
        this.registry.dispatch(data);
      }
    };
    s.onclose = () => {
      if (this.sock !== s) return;
      this.sock = null;
      this.stopViewSamples?.();
      this.stopViewSamples = undefined;
      this.registry.setConnected(false);
      suspendAltLoopback();
      this.scheduleReconnect();
    };
    s.onerror = () => s.close();
  }

  private scheduleReconnect(): void {
    if (this.stopped) return;
    if (this.timer) clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.timer = null;
      this.connect();
    }, this.backoff);
    this.backoff = Math.min(this.backoff * 2, 30_000);
  }
}
