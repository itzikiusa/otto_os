/** Who can open an invitation, and what a connection check found, in plain words. */
import type { RoomReach } from '../../lib/api/room-types';

const REACH: Record<RoomReach, string> = {
  public: 'Anyone you send this link to can open it.',
  tailscale: 'People in your Tailscale network can open this link.',
  network: 'People on the same network as this Mac can open this link.',
  this_mac: 'Only this Mac can open this link.',
};
export function reachLine(reach: RoomReach): string { return REACH[reach]; }

export interface ConnectionFacts {
  reach: RoomReach;
  /** A server that tells this Mac its own outside address is set. */
  lookup: boolean;
  relayConfigured: boolean; relayOnly: boolean;
  /** A relay server is saved without its secret, so nobody is sent to it. */
  relayWithoutSecret?: boolean;
  /** What this window found with those servers. */
  outside: boolean; relay: boolean;
}
export interface ConnectionVerdict { tone: 'good' | 'partly' | 'bad'; text: string }

/** Will voice and screens work, and if not, the one thing to change. */
export function connectionVerdict(f: ConnectionFacts): ConnectionVerdict {
  if (f.relay) return { tone: 'good', text: 'Voice and screens will work, also for people on other networks.' };
  if (f.relayWithoutSecret) return { tone: f.relayOnly ? 'bad' : 'partly', text: f.relayOnly
    ? 'Voice and screens won’t work. They may only use the relay server, and its shared secret is missing. Add it under Advanced.'
    : 'The relay server isn’t used, because its shared secret is missing. Add it under Advanced.' };
  if (f.relayOnly) return { tone: 'bad', text: f.relayConfigured
    ? 'Voice and screens won’t work. They may only use the relay server, and it doesn’t answer. Check its address and secret under Advanced.'
    : 'Voice and screens won’t work. They may only use a relay server, and none is set. Add one under Advanced, or turn that option off.' };
  if (f.relayConfigured) return { tone: 'partly', text: 'The relay server doesn’t answer. Voice and screens work only for people this Mac can reach directly. Check its address and secret under Advanced.' };
  if (f.outside) return { tone: 'good', text: 'Voice and screens will work for most people. Some office and hotel networks block them. For those, add a relay server under Advanced.' };
  if (f.lookup) return { tone: 'partly', text: 'The STUN server doesn’t answer. Voice and screens work only on your own network. Check its address under Advanced.' };
  if (f.reach === 'public') return { tone: 'partly', text: 'Voice and screens work only on your own network. To include people elsewhere, add a relay server under Advanced.' };
  return { tone: 'good', text: f.reach === 'tailscale'
    ? 'Voice and screens will work for people in your Tailscale network.'
    : 'Voice and screens will work for people on your own network.' };
}
