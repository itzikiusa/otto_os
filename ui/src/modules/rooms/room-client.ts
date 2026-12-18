import { safeJsonParseObject } from '../../lib/safeJson.ts';
import type { RoomAction, RoomCredential, RoomEvent } from '../../lib/api/room-types';
import type { Transcript } from '../../lib/api/types';
import { roomSocketAddress } from './room-state.ts';
import { RelaySocket } from '../../lib/relaySocket.ts';
export type RoomConnection = 'connecting' | 'connected' | 'disconnected' | 'ended';
export const JOIN_UNREACHABLE = 'Couldn’t reach the host. Check the link or ask the host to keep Otto open, then try again.';
/** Intentionally independent of api/client: a remote guest must never read owner auth. */
export async function joinRoom(origin: string, roomId: string, invite: string, name: string): Promise<RoomCredential> {
  return roomRequest(origin, null, '/room-join', {
    method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify({room_id: roomId, invite, name}),
  }, r => r.json());
}
type RoomRequestInit = RequestInit & { timeoutMs?: number };

/** Keep the timeout and caller cancellation active until the response body
 *  is read. A stalled transfer after headers otherwise blocks every poll. */
async function roomRequest<T>(
  origin: string,
  credential: RoomCredential | null,
  path: string,
  init: RoomRequestInit,
  read: (response: Response) => Promise<T>,
): Promise<T> {
  const { timeoutMs = 15_000, signal: callerSignal, ...rest } = init;
  const controller = new AbortController();
  let timedOut = false;
  const onCallerAbort = () => controller.abort(callerSignal?.reason);
  if (callerSignal?.aborted) controller.abort(callerSignal.reason);
  callerSignal?.addEventListener('abort', onCallerAbort, { once: true });
  const timer = timeoutMs > 0 ? setTimeout(() => { timedOut = true; controller.abort(); }, timeoutMs) : null;
  let response: Response | undefined;
  try {
    response = await fetch(new URL(`/api/v1${path}`, origin), {
      ...rest,
      signal: controller.signal,
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
      headers: credential ? {...(rest.headers as Record<string, string> | undefined), 'x-otto-room-token': credential.token} : rest.headers,
    });
    if (!response.ok) {
      const problem = await response.json().catch(() => ({})) as {message?: string};
      const fallback = credential ? `The host refused this request (${response.status}).` : 'Couldn’t join this room. Ask the host for a fresh invitation.';
      throw new Error(problem.message ?? fallback);
    }
    return await read(response);
  } catch (e) {
    if (callerSignal?.aborted) throw callerSignal.reason ?? e;
    if (timedOut) throw new Error('The host took too long to respond. Try again.');
    if (!response) throw new Error(JOIN_UNREACHABLE);
    throw e;
  } finally {
    if (timer) clearTimeout(timer);
    callerSignal?.removeEventListener('abort', onCallerAbort);
  }
}
/** A request to the room host authenticated ONLY by the room capability
 *  (header, never the URL) — owner auth is never read or sent. */
export function roomFetch(origin: string, credential: RoomCredential, path: string, init: RoomRequestInit = {}): Promise<Response> {
  return roomRequest(origin, credential, path, init, async r => r);
}
/** Store a pasted image on the host and type its path (driver only). */
export async function pasteRoomImage(origin: string, credential: RoomCredential, grantEpoch: number, png: Blob): Promise<void> {
  await roomFetch(origin, credential, `/room-paste/${encodeURIComponent(credential.room_id)}`, {
    method: 'POST', body: png, headers: {'Content-Type': 'image/png', 'x-otto-grant-epoch': String(grantEpoch)},
  });
}
/** The shared session's conversation page (same shape as the owner's `GET …/transcript`). */
export async function fetchRoomTranscript(
  origin: string,
  credential: RoomCredential,
  opts: number | { limit?: number; before?: string; signal?: AbortSignal } = 80,
): Promise<Transcript> {
  const { limit = 80, before, signal } = typeof opts === 'number' ? { limit: opts } : opts;
  const params = new URLSearchParams({ limit: String(limit) });
  if (before) params.set('before', before);
  return roomRequest(origin, credential, `/room-transcript/${encodeURIComponent(credential.room_id)}?${params.toString()}`, { signal }, r => r.json());
}
/** A transcript image as a revocable blob URL. */
export async function roomImageUrl(origin: string, credential: RoomCredential, imageId: string): Promise<string> {
  const image = await roomRequest(origin, credential, `/room-transcript/${encodeURIComponent(credential.room_id)}/images/${encodeURIComponent(imageId)}`, {}, r => r.blob());
  return URL.createObjectURL(image);
}
/** Submit a prompt (or, with `submit: false`, raw keys such as Esc) as the driver. */
export async function roomPrompt(origin: string, credential: RoomCredential, grantEpoch: number, text: string, submit: boolean): Promise<void> {
  await roomFetch(origin, credential, `/room-prompt/${encodeURIComponent(credential.room_id)}`, {
    method: 'POST', body: JSON.stringify({text, submit}),
    headers: {'Content-Type': 'application/json', 'x-otto-grant-epoch': String(grantEpoch)},
  });
}
/** The session-room transport: a `RelaySocket` on the `otto-room` subprotocol. */
export class RoomClient {
  private relay: RelaySocket<RoomEvent>;
  readonly origin: string;
  readonly credential: RoomCredential;
  constructor(origin: string, credential: RoomCredential, event: (event: RoomEvent) => void, status: (status: RoomConnection) => void) {
    this.origin = origin; this.credential = credential;
    this.relay = new RelaySocket<RoomEvent>({
      url: roomSocketAddress(origin, credential.room_id), protocol: 'otto-room', token: credential.token,
      maxBytes: 1024 * 1024, silenceMs: 10000, heartbeatMs: 5000, heartbeat: JSON.stringify({type: 'heartbeat'} satisfies RoomAction),
      // Explicit retry remains available; automatic retries are bounded by server credential expiry.
      maxAttempts: 6, backoff: attempt => Math.min(30000, 1000 * 2 ** attempt),
      parse: data => { const ev = safeJsonParseObject<Record<string, unknown>>(data, {}); return typeof ev.type === 'string' ? (ev as unknown as RoomEvent) : null; },
      connectedBy: event => event.type === 'snapshot',
      endedBy: event => event.type === 'ended',
      onEvent: event,
      // The room page keeps its own explicit retry, so running out of attempts reads as disconnected.
      onStatus: s => status(s === 'gave-up' ? 'disconnected' : s),
    });
  }
  connect(): void { this.relay.connect(); }
  send(action: RoomAction): boolean { return this.relay.send(JSON.stringify(action)); }
  terminal(): WebSocket { return new WebSocket(roomSocketAddress(this.origin, this.credential.room_id, true), ['otto-room', this.credential.token]); }
  dispose(): void { this.relay.dispose(); }
}
