// Only fixed labels, bounded durations and normalized dates reach the
// clipboard. Client observations are supplied by the person using the client.
export type CatalogRead = {
  elapsedMs: number;
  lastSuccess: number | null;
  enabled: boolean | null;
};
export type ClientObservation = {
  elapsedMs?: number;
  elapsedByPhase?: Partial<Record<(typeof symptoms)[Symptom][2], number>>;
  lastConnected?: string;
  toolCheck?: { result: 'visible' | 'missing'; at: number };
};

export const symptoms = {
  unknown: ['Choose a symptom', 'Choose the message you saw in the client. Otto does not contact that client.', 'Unknown'],
  setup: ['Client setup', 'Check which setup the client uses. A local helper runs on the computer running the client. Direct HTTP uses no helper.', 'Setup'],
  refused: ['Connection refused', 'Check which computer the address names. On a different Mac, localhost points back to the client. Compare the destination with the active HTTPS address in Daemon settings on the Otto host.', 'Connection'],
  negotiation: ['Version negotiation timed out', 'Initialization did not finish in time. Record the elapsed time shown by the client. A timeout alone does not identify the cause.', 'Initialization'],
  catalog: ['Connected but tools are missing', 'Compare the enabled tools in Otto with the tools shown by the client. Refresh the client’s tool list after the host returns.', 'Tool catalog'],
  stale: ['Tools listed but disconnected', 'The client can keep an old tool list after a disconnect. Check the connection status in the affected session. Reconnect that session and verify its tools before retrying.', 'Reconnect'],
  closed: ['Bridge closed after update', 'If the bridge exited, reconnect it from the affected client. Reopen that client if it cannot reconnect. Other clients can stay open.', 'Reconnect'],
  unsupported: ['Transport unsupported', 'Check the transport supported by the installed client version. If it cannot use direct HTTP, choose a supported setup such as the paired bridge on a Mac running Otto.', 'Setup'],
  reconnecting: ['Client reconnecting', 'Wait for the affected client to reconnect, then refresh its tool list. Leave other working clients open.', 'Reconnect'],
  unavailable: ['Host unavailable', 'Check whether the Otto host is awake, has finished updating and is on the same network. A direct client on another computer does not depend on this Mac’s local bridge.', 'Connection'],
  changed: ['Host configuration changed', 'Compare the saved address with the active one in Daemon settings on the host. Ask the host owner to confirm the change before updating this connection.', 'Setup'],
  denied: ['Access denied', 'Stop retrying this connection and ask the host owner to check access for this client. A denial does not mean other clients are offline.', 'Access'],
} as const;
export type Symptom = keyof typeof symptoms;
export type Transport = 'local' | 'direct' | 'paired' | 'unknown';

const setup = {
  local: 'The client, helper and Otto run on the same Mac. Compare the helper in the client setup with the one in the installed version of Otto.',
  paired: 'The helper runs on the client Mac. Compare the address in Settings → Remote computers on that Mac with Settings → Daemon on the Otto host.',
  direct: 'Direct HTTP uses no helper. On another Mac, localhost points back to the client. Compare the host and port in shared instructions with Settings → Daemon on the Otto host.',
};

export function connectionGuidance(transport: Transport, symptom: Symptom): string {
  if (transport !== 'unknown' && (symptom === 'unknown' || symptom === 'setup')) return setup[transport];
  if (transport === 'local' && (symptom === 'refused' || symptom === 'unavailable')) {
    return 'Leave the client open. A running local helper retries after a temporary catalog error and can request a refresh after Otto restarts. If the client was idle, check its status and tools in that session. Reconnect the local helper if it stopped.';
  }
  if (transport === 'local' && symptom === 'stale') {
    return 'An old list can remain visible after the helper exits. Check the affected session in /mcp. If its connection failed, choose Bridge closed after update for recovery steps. A new client can work while the original session is still disconnected.';
  }
  if (transport === 'local' && symptom === 'closed') {
    return 'A closed pipe needs a new helper. Once Otto is ready, open /mcp in interactive Claude Code, select the affected Otto server and choose Reconnect. In standalone Codex CLI, finish active work, exit that CLI, then run codex resume in the same project and select your saved conversation. Check /mcp for Otto’s tools.';
  }
  if (transport === 'paired' && symptom === 'refused') return setup.paired;
  if (transport === 'paired' && symptom === 'unavailable') {
    return 'Check that the Otto host is awake, has finished updating and is on the same network. On the client Mac, check the saved host in Settings → Remote computers.';
  }
  if (transport === 'paired' && symptom === 'closed') {
    return 'The helper runs on the client Mac. Check the host in Settings → Remote computers there. If the helper stopped, reconnect it in the affected client once the host is back.';
  }
  return symptoms[symptom][1];
}

function utc(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms) || ms < 0 || ms > Date.now()) return 'Unknown';
  return new Date(ms).toISOString().slice(0, 19).replace('T', ' ') + ' UTC';
}

export function clientTime(local?: string): string {
  // datetime-local has no time zone. Reject rollover dates and local times
  // skipped when a clock moves forward. Never copy the original field.
  if (typeof local !== 'string' || !/^\d{4}-\d\d-\d\dT\d\d:\d\d$/.test(local)) return 'Unknown';
  const date = new Date(local);
  const normalized = new Date(date.getTime() - date.getTimezoneOffset() * 60_000);
  if (!Number.isFinite(date.getTime()) || normalized.toISOString().slice(0, 16) !== local) return 'Unknown';
  return utc(date.getTime());
}

export function duration(value?: number): string {
  return value !== undefined && Number.isSafeInteger(value) && value >= 0
    ? value + ' ms' : 'Unknown';
}

export function connectionSummary(read: CatalogRead, transport: Transport, symptom: Symptom, client: ClientObservation = {}): string {
  const mode = transport === 'local' ? 'Local stdio bridge' : transport === 'paired' ? 'Paired remote bridge'
    : transport === 'direct' ? 'Direct HTTP or HTTPS' : 'Unknown';
  const item = Object.hasOwn(symptoms, symptom) && symptom !== 'unknown' ? symptoms[symptom] : null;
  const elapsed = Number.isFinite(read.elapsedMs) && read.elapsedMs >= 0 ? duration(Math.round(read.elapsedMs)) : 'Unknown';
  const last = read.lastSuccess === null ? 'None observed in this view' : utc(read.lastSuccess);
  const check = client.toolCheck;
  const checked = check && utc(check.at);
  const tools = check?.result === 'visible' ? 'Tools visible' : check?.result === 'missing' ? 'Tools missing' : null;
  return [
    'Otto MCP · ' + mode, 'Reported symptom · ' + (item?.[0] ?? 'Unknown'),
    'Reported phase · ' + (item?.[2] ?? 'Unknown') + ' · ' + duration(client.elapsedMs),
    'Reported last client connection\n' + clientTime(client.lastConnected),
    'Reported client tool list · ' + (tools && checked && checked !== 'Unknown' ? tools + ' · ' + checked : 'Not checked'),
    'Client connection and negotiation · Unverified',
    'Otto catalog read · ' + (read.enabled === null ? 'Failed' : 'Succeeded') + ' · ' + elapsed,
    'External tools · ' + (read.enabled === null ? 'Unknown' : read.enabled ? 'Enabled' : 'Disabled'),
    'Last successful catalog read\n' + last,
  ].join('\n');
}
