// Phone access API (docs/contracts/api.md "Phone access"). Owner routes need
// a person's desktop credential; `/phone/pair/*` are public (the one-time code
// / poll secret in the body is the credential).
import { api, authedResponse } from './client';
import { handoffRouteOf, validateHandoffBinding, type HandoffBinding } from '../phonePair';
import { machineIdentityHeaders, type MachineIdentity } from '../remoteComputer';
import type {
  PhoneApprovePairingReq, PhoneCreatePairingReq, PhoneHandoffBinding, PhoneHandoffEntityQuery, PhoneHandoffSnapshot, PhoneMachineIdentity,
} from './types/phone-operations';
import type {
  PairClaimResult, PairPollResult, PairingCreated, PairingView, PhoneAccessStatus, PhoneDevice,
} from './types';

// Pin every decision to the identity read when the sheet opened. The API
// base still comes from the transport, never from the QR or a display name.
async function phonePost<T>(path: string, machine: MachineIdentity, body?: unknown): Promise<T> {
  const response = await authedResponse(path, {
    method: 'POST', headers: machineIdentityHeaders(machine),
    ...(body !== undefined ? { contentType: 'application/json', body: JSON.stringify(body) } : {}),
  });
  return response.json();
}

function wireBinding(next: string | null, handoff: HandoffBinding, machine: MachineIdentity): PhoneHandoffBinding {
  const b = validateHandoffBinding(handoff);
  if (!b || b.machineId !== machine.machineId || handoffRouteOf(b) !== next) {
    throw new Error('The handoff target changed. Close this sheet and select the session again.');
  }
  return { machine_id: b.machineId, workspace_id: b.workspaceId, entity_kind: b.entityKind, entity_id: b.entityId, revision: b.revision };
}

export const phoneApi = {
  async identity(servedUrl: string): Promise<MachineIdentity> {
    const info = await api.get<PhoneMachineIdentity>('/phone/identity');
    const machine = { machineId: info.machine_id, origin: info.origin, fingerprint: info.fingerprint ?? null };
    const headers = machineIdentityHeaders(machine);
    if (!machine.machineId.trim() || headers['X-Otto-Expected-Origin'] !== servedUrl.trim().toLowerCase().replace(/\/+$/, '')
      || (machine.fingerprint && !headers['X-Otto-Expected-Fingerprint'])) {
      throw new Error('The Mac serving Otto changed. Close this sheet and reselect the computer.');
    }
    return machine;
  },
  status: () => api.get<PhoneAccessStatus>('/phone/status'),
  serve: (enabled: boolean) => api.long.post<PhoneAccessStatus>('/phone/serve', { enabled }),
  createPairing(next: string | null, machine: MachineIdentity, handoff?: HandoffBinding | null) {
    const request: PhoneCreatePairingReq = { next, ...(handoff ? { handoff: wireBinding(next, handoff, machine) } : {}) };
    return phonePost<PairingCreated>('/phone/pairings', machine, request);
  },
  async handoffByEntity(query: PhoneHandoffEntityQuery, signal?: AbortSignal): Promise<PhoneHandoffSnapshot | null> {
    const params = new URLSearchParams({ entity_kind: query.entity_kind, entity_id: query.entity_id });
    if (query.revision !== undefined) params.set('revision', query.revision);
    try {
      return await api.bg.get<PhoneHandoffSnapshot>(`/phone/handoffs/by-entity?${params}`, signal);
    } catch (error) {
      // Older daemons have only /handoffs/{id}. A missing route or record
      // keeps a plain desktop request local. Never swallow identity failures.
      const status = (error as { status?: number } | null)?.status;
      if (status === 404 || status === 405) return null;
      throw error;
    }
  },
  async createHandoff(next: string, machine: MachineIdentity, handoff: HandoffBinding): Promise<HandoffBinding> {
    const binding = wireBinding(next, handoff, machine);
    const snap = await phonePost<PhoneHandoffSnapshot>('/phone/handoffs', machine, { binding });
    if (snap.route !== next || !snap.handoff_id || !validateHandoffBinding({ ...handoff, handoffId: snap.handoff_id })) {
      throw new Error('Couldn’t verify the handoff. Select the session again.');
    }
    return { ...handoff, handoffId: snap.handoff_id };
  },
  pairing: (id: string) => api.bg.get<PairingView>(`/phone/pairings/${encodeURIComponent(id)}`),
  approve(id: string, machine: MachineIdentity, name?: string) {
    const request: PhoneApprovePairingReq | undefined = name ? { name } : undefined;
    return phonePost<PairingView>(`/phone/pairings/${encodeURIComponent(id)}/approve`, machine, request);
  },
  deny: (id: string, machine: MachineIdentity) =>
    phonePost<PairingView>(`/phone/pairings/${encodeURIComponent(id)}/deny`, machine),
  devices: () => api.get<PhoneDevice[]>('/phone/devices'),
  rename: (id: string, name: string) => api.patch<PhoneDevice>(`/phone/devices/${encodeURIComponent(id)}`, { name }),
  revoke: (id: string) => api.del<void>(`/phone/devices/${encodeURIComponent(id)}`),
  revokeAll: () => api.post<{ revoked: number }>('/phone/devices/revoke-all'),
  unpairSelf: () => api.del<void>('/phone/device/me'),
  /** `claimNonce` (16–128 ASCII chars) makes a retry of the same claim idempotent. */
  claim: (code: string, claimNonce?: string) =>
    api.post<PairClaimResult>('/phone/pair/claim', { code, claim_nonce: claimNonce }),
  poll: (pairingId: string, pollSecret: string, signal?: AbortSignal) =>
    api.bg.post<PairPollResult>('/phone/pair/poll', { pairing_id: pairingId, poll_secret: pollSecret }, signal),
};
