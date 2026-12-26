// Phone access API (docs/contracts/api.md "Phone access"). Owner routes need
// a person's desktop credential; `/phone/pair/*` are public (the one-time code
// / poll secret in the body is the credential).
import { api } from './client';
import type {
  PairClaimResult, PairPollResult, PairingCreated, PairingView, PhoneAccessStatus, PhoneDevice, PhonePairVia, PhoneTunnel,
} from './types';

export const phoneApi = {
  status: () => api.get<PhoneAccessStatus>('/phone/status'),
  serve: (enabled: boolean) => api.long.post<PhoneAccessStatus>('/phone/serve', { enabled }),
  tunnel: () => api.get<PhoneTunnel>('/phone/tunnel'),
  /** No `token` keeps the stored one. */
  setTunnel: (hostname: string, token?: string) => api.put<PhoneTunnel>('/phone/tunnel', { hostname, token }),
  removeTunnel: () => api.del<void>('/phone/tunnel'),
  enableTunnel: (enabled: boolean) => api.long.post<PhoneTunnel>('/phone/tunnel/enable', { enabled }),
  /** Opens the public hostname and sees whether it leads here. */
  checkTunnel: () => api.long.post<PhoneTunnel>('/phone/tunnel/check'),
  createPairing: (next: string | null, via?: PhonePairVia) => api.post<PairingCreated>('/phone/pairings', { next, via }),
  pairing: (id: string) => api.bg.get<PairingView>(`/phone/pairings/${encodeURIComponent(id)}`),
  approve: (id: string) => api.post<PairingView>(`/phone/pairings/${encodeURIComponent(id)}/approve`),
  deny: (id: string) => api.post<PairingView>(`/phone/pairings/${encodeURIComponent(id)}/deny`),
  devices: () => api.get<PhoneDevice[]>('/phone/devices'),
  rename: (id: string, name: string) => api.patch<PhoneDevice>(`/phone/devices/${encodeURIComponent(id)}`, { name }),
  revoke: (id: string) => api.del<void>(`/phone/devices/${encodeURIComponent(id)}`),
  revokeAll: () => api.post<{ revoked: number }>('/phone/devices/revoke-all'),
  me: () => api.get<{ device: PhoneDevice | null }>('/phone/device/me'),
  unpairSelf: () => api.del<void>('/phone/device/me'),
  /** `claimNonce` (16–128 ASCII chars) makes a retry of the same claim idempotent. */
  claim: (code: string, claimNonce?: string) =>
    api.post<PairClaimResult>('/phone/pair/claim', { code, claim_nonce: claimNonce }),
  poll: (pairingId: string, pollSecret: string, signal?: AbortSignal) =>
    api.bg.post<PairPollResult>('/phone/pair/poll', { pairing_id: pairingId, poll_secret: pollSecret }, signal),
};
