// The desktop opens its event sockets before a remote has been chosen.
// The pairing module publishes its transport synchronously on initialization
// and replacement. Always look up the current guard at send time.
import type { RemoteTransport } from './remoteComputer';

let current: RemoteTransport | undefined;

export function bindRemoteTransport(transport: RemoteTransport): void {
  current = transport;
}

export function getBoundRemoteTransport(): RemoteTransport | undefined {
  return current;
}
