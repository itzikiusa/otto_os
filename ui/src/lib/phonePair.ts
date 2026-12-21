// The router only needs to capture a pairing fragment and store its claim.
// Keep this public facade for phone UI and consumers outside the boot path.
import { handoffRouteOf, validNext, validPairCode, validateHandoffBinding, type HandoffBinding, type PairStorage } from './phone/pairState.ts';
export * from './phone/pairState.ts';
import { detectWeakNetwork, trimUtf8Bytes, type NetworkConnectionLike } from './phone/triageBudget.ts';
export * from './phone/triageBudget.ts';

export type HandoffSurface = 'desktop' | 'phone';

export interface HandoffDraft {
  surface: HandoffSurface;
  text: string;
  baseRevision: string;
  updatedAt: number;
}

export interface HandoffAcceptedAnswer {
  answerId: string;
  text: string;
  surface: HandoffSurface;
  revision: string;
  acceptedAt: number;
  idempotencyKey: string;
}

export interface HandoffTaskState {
  binding: HandoffBinding;
  desktopDraft: HandoffDraft | null;
  phoneDraft: HandoffDraft | null;
  mergedDraft: string;
  hasDivergentDrafts: boolean;
  acceptedAnswer: HandoffAcceptedAnswer | null;
}

export type HandoffAcceptResult =
  | { ok: true; idempotentReplay: boolean; answer: HandoffAcceptedAnswer; state: HandoffTaskState }
  | { ok: false; reason: 'empty_answer' | 'stale_revision' | 'already_accepted'; existingAnswer?: HandoffAcceptedAnswer; state: HandoffTaskState };

export interface HandoffReturnCheck {
  sameTask: boolean;
  machineMismatch: boolean;
  revisionChanged: boolean;
  hasDivergentDrafts: boolean;
}

/** Encode binding query parameters onto a route fragment without leaking secrets. */
export function formatHandoffDestination(route: string, binding?: HandoffBinding | null): string {
  const cleanRoute = validNext(route) ?? '';
  const valid = binding ? validateHandoffBinding(binding) : null;
  if (!valid) return cleanRoute;
  const targetRoute = cleanRoute || handoffRouteOf(valid) || '';
  const params = new URLSearchParams({
    m: valid.machineId,
    w: valid.workspaceId,
    k: valid.entityKind,
    e: valid.entityId,
    r: valid.revision,
  });
  if (valid.handoffId) params.set('h', valid.handoffId);
  return `${targetRoute}?${params.toString()}`;
}

/** Deep link for "Continue on phone" bound to exact `(machineId, workspaceId, entityKind, entityId, revision)`. */
export function continueHandoffUrl(servedUrl: string, binding: HandoffBinding): string | null {
  const valid = validateHandoffBinding(binding);
  if (!valid) return null;
  const route = handoffRouteOf(valid);
  if (!route) return null;
  return `${servedUrl.replace(/\/+$/, '')}/#/${formatHandoffDestination(route, valid)}`;
}

function mergeSurfaceDrafts(desktop: HandoffDraft | null, phone: HandoffDraft | null): { merged: string; divergent: boolean } {
  const d = desktop?.text.trim() ?? '';
  const p = phone?.text.trim() ?? '';
  if (!d && !p) return { merged: '', divergent: false };
  if (d && !p) return { merged: d, divergent: false };
  if (!d && p) return { merged: p, divergent: false };
  if (d === p) return { merged: d, divergent: false };
  return { merged: `[Desktop draft]\n${d}\n\n[Phone draft]\n${p}`, divergent: true };
}

/** Initialize a tracked task ledger for a desktop↔phone handoff. */
export function createHandoffTask(binding: HandoffBinding, initialDesktopDraft = '', nowMs = Date.now()): HandoffTaskState {
  const valid = validateHandoffBinding(binding);
  if (!valid) throw new Error('Invalid handoff binding');
  const desktopDraft: HandoffDraft | null = initialDesktopDraft
    ? { surface: 'desktop', text: initialDesktopDraft, baseRevision: valid.revision, updatedAt: nowMs }
    : null;
  const { merged, divergent } = mergeSurfaceDrafts(desktopDraft, null);
  return {
    binding: valid,
    desktopDraft,
    phoneDraft: null,
    mergedDraft: merged,
    hasDivergentDrafts: divergent,
    acceptedAnswer: null,
  };
}

/** Save a draft edit on `surface` while preserving the other surface's draft untouched. */
export function saveHandoffDraft(
  state: HandoffTaskState,
  surface: HandoffSurface,
  text: string,
  baseRevision = state.binding.revision,
  nowMs = Date.now(),
): HandoffTaskState {
  const entry: HandoffDraft = { surface, text, baseRevision, updatedAt: nowMs };
  const desktopDraft = surface === 'desktop' ? entry : state.desktopDraft;
  const phoneDraft = surface === 'phone' ? entry : state.phoneDraft;
  const { merged, divergent } = mergeSurfaceDrafts(desktopDraft, phoneDraft);
  return {
    ...state,
    desktopDraft,
    phoneDraft,
    mergedDraft: merged,
    hasDivergentDrafts: divergent,
  };
}

/** Accept at most ONE answer for the bound revision; replays idempotently on matching key. */
export function acceptHandoffAnswer(
  state: HandoffTaskState,
  opts: { surface: HandoffSurface; text: string; revision: string; idempotencyKey: string; answerId?: string; nowMs?: number },
): HandoffAcceptResult {
  const text = opts.text.trim();
  if (!text) return { ok: false, reason: 'empty_answer', state };
  if (opts.revision !== state.binding.revision) return { ok: false, reason: 'stale_revision', state };
  if (state.acceptedAnswer) {
    if (state.acceptedAnswer.idempotencyKey === opts.idempotencyKey) {
      return { ok: true, idempotentReplay: true, answer: state.acceptedAnswer, state };
    }
    return { ok: false, reason: 'already_accepted', existingAnswer: state.acceptedAnswer, state };
  }
  const answer: HandoffAcceptedAnswer = {
    answerId: opts.answerId ?? `ans_${opts.idempotencyKey}`,
    text,
    surface: opts.surface,
    revision: state.binding.revision,
    acceptedAt: opts.nowMs ?? Date.now(),
    idempotencyKey: opts.idempotencyKey,
  };
  return {
    ok: true,
    idempotentReplay: false,
    answer,
    state: { ...state, acceptedAnswer: answer },
  };
}

/** Verify an incoming/returning handoff binding against the active task state. */
export function reconcileHandoffReturn(state: HandoffTaskState, incoming: HandoffBinding): HandoffReturnCheck {
  const machineMismatch = state.binding.machineId !== incoming.machineId;
  const sameTask = !machineMismatch
    && state.binding.workspaceId === incoming.workspaceId
    && state.binding.entityKind === incoming.entityKind
    && state.binding.entityId === incoming.entityId;
  return {
    sameTask,
    machineMismatch,
    revisionChanged: state.binding.revision !== incoming.revision,
    hasDivergentDrafts: state.hasDivergentDrafts,
  };
}

/** `#/pair/<code>[/<next…>]` route segments → the code and validated next. */
export function parsePairRoute(parts: readonly string[]): { code: string; next: string | null } | null {
  if (parts[0] !== 'pair' || parts.length < 2) return null;
  const code = parts[1];
  if (!validPairCode(code)) return null;
  const rest = parts.slice(2).join('/');
  return { code, next: rest ? validNext(rest) : null };
}

/** The pairing URL a QR encodes (what the daemon returns, rebuilt for links). */
export function pairUrl(servedUrl: string, code: string, next?: string | null): string {
  const base = servedUrl.replace(/\/+$/, '');
  const n = validNext(next ?? null);
  return `${base}/#/pair/${code}${n ? `/${n}` : ''}`;
}

/** The deep link to one session / thread on the served URL. */
export function continueUrl(servedUrl: string, route: string): string | null {
  const n = validNext(route);
  if (n == null) return null;
  return `${servedUrl.replace(/\/+$/, '')}/#/${n}`;
}

/** Seconds left until `expiresAt` (0 when past / unparsable). */
export function secondsLeft(expiresAt: string | null | undefined, nowMs: number): number {
  const t = expiresAt ? Date.parse(expiresAt) : NaN;
  if (!Number.isFinite(t)) return 0;
  return Math.max(0, Math.ceil((t - nowMs) / 1000));
}

// ---- Pass 5 shared phone-access helpers (OT-36.07/08/09/10/20/21/24) ----

export const LOW_DATA_SCROLLBACK_LINES = 120;
export const LOW_DATA_SCROLLBACK_BYTES = 16_384;
const LOW_DATA_SCROLLBACK_KEY = 'otto_phone_low_data_scrollback';
const LOW_POWER_PREF_KEY = 'otto_phone_low_power_auto';
const prefStore = (s?: PairStorage | null): PairStorage | null =>
  s !== undefined ? s : (typeof localStorage !== 'undefined' ? localStorage : null);

export function loadLowDataScrollbackPref(s?: PairStorage | null, conn?: NetworkConnectionLike | null): boolean {
  try {
    const v = prefStore(s)?.getItem(LOW_DATA_SCROLLBACK_KEY);
    if (v === '1' || v === '0') return v === '1';
  } catch { /* ignore */ }
  return detectWeakNetwork(conn);
}
export function saveLowDataScrollbackPref(enabled: boolean, s?: PairStorage | null): void {
  try { prefStore(s)?.setItem(LOW_DATA_SCROLLBACK_KEY, enabled ? '1' : '0'); } catch { /* ignore */ }
}

export function validateApprovalDeviceName(raw: string | null | undefined): { valid: boolean; cleaned: string; error: string } {
  const cleaned = (raw ?? '').replace(/[\u0000-\u001f\u007f]/g, '').trim();
  const chars = Array.from(cleaned);
  return chars.length > 64
    ? { valid: false, cleaned: chars.slice(0, 64).join(''), error: 'Use 64 characters or fewer.' }
    : { valid: true, cleaned, error: '' };
}

export interface VerifiedConnectionSummary { verifiedAtIso?: string; verifiedAtEpoch?: number; peerIp?: string | null; transport?: string | null; machineName?: string | null; }
export function formatLastVerifiedConnection(
  fallbackLastSeenIso: string | null | undefined,
  fallbackIp: string | null | undefined,
  record?: VerifiedConnectionSummary | null,
): { timestamp: string | null; summary: string; verified: boolean } {
  const recordIso = record?.verifiedAtIso
    ?? (typeof record?.verifiedAtEpoch === 'number' && Number.isFinite(record.verifiedAtEpoch)
      ? new Date(record.verifiedAtEpoch * 1000).toISOString()
      : null);
  const recordMs = recordIso ? Date.parse(recordIso) : NaN;
  const fallbackMs = fallbackLastSeenIso ? Date.parse(fallbackLastSeenIso) : NaN;

  // OT-36.08: select the NEWEST verified observation with its matching IP and
  // metadata so a stale cached record never overrides a newer authenticated reconnect.
  const useFallback = Number.isFinite(fallbackMs) && (!Number.isFinite(recordMs) || fallbackMs > recordMs);
  if (useFallback) {
    const ip = fallbackIp ?? null;
    const machineSuffix = record?.machineName ? ` on ${record.machineName}` : '';
    const transport = `${record?.transport ?? 'Tailscale'}${machineSuffix}`;
    return {
      timestamp: fallbackLastSeenIso ?? null,
      summary: [transport, ip].filter(Boolean).join(' · '),
      verified: Boolean(fallbackLastSeenIso),
    };
  }
  const ip = record?.peerIp ?? fallbackIp ?? null;
  const transport = (record?.transport ?? 'Tailscale') + (record?.machineName ? ` on ${record.machineName}` : '');
  const ts = recordIso ?? fallbackLastSeenIso ?? null;
  return { timestamp: ts, summary: [transport, ip].filter(Boolean).join(' · '), verified: Boolean(ts) };
}

export interface RevokePreviewData {
  device_name?: string;
  recently_active?: boolean;
  active_sessions?: { id: string; title: string; kind?: string }[];
  pending_handoffs?: { id: string; title: string; kind?: string }[];
  total_affected?: number;
}
export function buildRevokeImpactMessage(deviceName: string, preview?: RevokePreviewData | null): string {
  // OT-36.09: reserve the empty-state assertion for a successful preview response.
  if (preview == null) {
    return `Revoke “${deviceName}”? Impact preview is unavailable right now — retry to check attached sessions before revoking, or proceed knowing any active terminals or threads on this phone will disconnect immediately.`;
  }
  const affected = [...(preview.active_sessions ?? []), ...(preview.pending_handoffs ?? [])];
  if (affected.length === 0) {
    const note = preview.recently_active
      ? 'This phone was active recently — open terminals and threads on it will disconnect at once.'
      : 'No active sessions or pending handoffs are currently attached to this phone.';
    return `Revoke “${deviceName}”? ${note} It must be paired again to reconnect.`;
  }
  const sample = affected.slice(0, 3).map((item) => item.title).join(', ');
  const more = affected.length > 3 ? ` (+${affected.length - 3} more)` : '';
  return `Revoke “${deviceName}”? Affected now (${affected.length}): ${sample}${more}. They will disconnect immediately and this phone must be paired again to return.`;
}

export interface InvitationExpiryForecast {
  remainingSecs: number;
  estimatedSetupSecs: number;
  atRisk: boolean;
  expired: boolean;
  checkingStatus: boolean;
  warning: string | null;
}
export function forecastInvitationExpiry(
  expiresAt: string | null | undefined,
  nowMs: number,
  estimatedSetupSecs = 90,
  opts: { authoritativeExpired?: boolean } = {},
): InvitationExpiryForecast {
  const setup = Math.max(15, Math.round(estimatedSetupSecs));
  const remainingSecs = secondsLeft(expiresAt, nowMs);
  if (remainingSecs <= 0) {
    // OT-36.24: once the displayed deadline passes, do not prematurely declare
    // the invitation expired (Mac approval extends the server collection window).
    // Report checking status until an authoritative expiry arrives from the Mac.
    if (opts.authoritativeExpired) {
      return {
        remainingSecs: 0,
        estimatedSetupSecs: setup,
        atRisk: true,
        expired: true,
        checkingStatus: false,
        warning: 'This invitation has expired. Create a fresh one before starting setup.',
      };
    }
    return {
      remainingSecs: 0,
      estimatedSetupSecs: setup,
      atRisk: true,
      expired: false,
      checkingStatus: true,
      warning: 'Countdown reached 0s — checking with your Mac for approval status before asking for a new code.',
    };
  }
  const atRisk = remainingSecs < setup + 15;
  return {
    remainingSecs,
    estimatedSetupSecs: setup,
    atRisk,
    expired: false,
    checkingStatus: false,
    warning: atRisk ? `Expires in ${remainingSecs}s — remote setup typically takes ~${setup}s. Create a fresh code first so setup won’t fail mid-way.` : null,
  };
}

export function formatMobileNotificationPreview(machineName: string, actionTitle: string, promptText: string, hidePromptText: boolean): { title: string; body: string; redacted: boolean } {
  const title = machineName.trim() ? `${machineName.trim()} · ${actionTitle.trim()}` : actionTitle.trim();
  if (hidePromptText) return { title, body: 'Prompt hidden on lock screen — open Otto to review.', redacted: true };
  return { title, body: trimUtf8Bytes(promptText.trim(), 160).text, redacted: false };
}

export interface PowerAwareProfile { lowPower: boolean; animationsEnabled: boolean; pairPollMs: number; shareRecheckMs: number; reason: string; }
export interface PowerSignalsSnapshot {
  batteryLevel: number | null;
  charging: boolean | null;
  reducedMotion: boolean;
  saveData: boolean;
}
export function loadLowPowerAutoPref(s?: PairStorage | null): boolean {
  try { return prefStore(s)?.getItem(LOW_POWER_PREF_KEY) !== '0'; } catch { return true; }
}
export function saveLowPowerAutoPref(enabled: boolean, s?: PairStorage | null): void {
  try { prefStore(s)?.setItem(LOW_POWER_PREF_KEY, enabled ? '1' : '0'); } catch { /* ignore */ }
}
export function resolvePowerAwareProfile(signals: { batteryLevel?: number | null; charging?: boolean | null; reducedMotion?: boolean; saveData?: boolean; manualLowPower?: boolean; } = {}): PowerAwareProfile {
  const lowBattery = typeof signals.batteryLevel === 'number' && signals.batteryLevel <= 0.2 && signals.charging !== true;
  const reasons = [
    signals.manualLowPower ? 'Low-power mode enabled' : '',
    lowBattery ? 'Battery at or below 20%' : '',
    signals.reducedMotion ? 'Reduced motion active' : '',
    signals.saveData ? 'Data Saver active' : '',
  ].filter(Boolean);
  const lowPower = reasons.length > 0;
  return { lowPower, animationsEnabled: !lowPower, pairPollMs: lowPower ? 6_000 : 1_500, shareRecheckMs: lowPower ? 180_000 : 60_000, reason: lowPower ? reasons.join(' · ') : 'Standard power profile' };
}

interface BatteryManagerLike {
  level: number;
  charging: boolean;
  addEventListener?: (type: string, listener: () => void) => void;
  removeEventListener?: (type: string, listener: () => void) => void;
}

interface ConnectionEventTargetLike extends NetworkConnectionLike {
  addEventListener?: (type: string, listener: () => void) => void;
  removeEventListener?: (type: string, listener: () => void) => void;
}

/** Observe live battery, Data Saver / weak network, and reduced-motion signals (OT-36.20). */
export function observePowerSignals(
  onChange: (snap: PowerSignalsSnapshot) => void,
  env?: {
    getBattery?: () => Promise<BatteryManagerLike>;
    connection?: ConnectionEventTargetLike | null;
    matchMedia?: (query: string) => MediaQueryList | null;
  },
): () => void {
  let disposed = false;
  const snap: PowerSignalsSnapshot = {
    batteryLevel: null,
    charging: null,
    reducedMotion: false,
    saveData: false,
  };
  const emit = (): void => {
    if (!disposed) onChange({ ...snap });
  };

  const nav = typeof navigator !== 'undefined'
    ? (navigator as Navigator & {
        getBattery?: () => Promise<BatteryManagerLike>;
        connection?: ConnectionEventTargetLike;
      })
    : null;
  const conn = env && 'connection' in env ? (env.connection ?? null) : (nav?.connection ?? null);
  const mmFn = env?.matchMedia ?? (typeof window !== 'undefined' && typeof window.matchMedia === 'function' ? window.matchMedia.bind(window) : null);
  const mql = mmFn ? mmFn('(prefers-reduced-motion: reduce)') : null;

  const readSyncSignals = (): void => {
    snap.saveData = detectWeakNetwork(conn);
    snap.reducedMotion = Boolean(mql?.matches);
    emit();
  };
  readSyncSignals();

  const onConnChange = (): void => {
    snap.saveData = detectWeakNetwork(conn);
    emit();
  };
  const onMotionChange = (): void => {
    snap.reducedMotion = Boolean(mql?.matches);
    emit();
  };

  conn?.addEventListener?.('change', onConnChange);
  mql?.addEventListener?.('change', onMotionChange);

  let battery: BatteryManagerLike | null = null;
  const onBatteryChange = (): void => {
    if (!battery) return;
    snap.batteryLevel = typeof battery.level === 'number' && Number.isFinite(battery.level) ? battery.level : null;
    snap.charging = typeof battery.charging === 'boolean' ? battery.charging : null;
    emit();
  };

  const getBattery = env?.getBattery ?? (typeof nav?.getBattery === 'function' ? nav.getBattery.bind(nav) : null);
  if (getBattery) {
    void getBattery().then((mgr) => {
      if (disposed || !mgr) return;
      battery = mgr;
      onBatteryChange();
      battery.addEventListener?.('levelchange', onBatteryChange);
      battery.addEventListener?.('chargingchange', onBatteryChange);
    }).catch(() => { /* Battery Status API unavailable or blocked */ });
  }

  return () => {
    disposed = true;
    conn?.removeEventListener?.('change', onConnChange);
    mql?.removeEventListener?.('change', onMotionChange);
    battery?.removeEventListener?.('levelchange', onBatteryChange);
    battery?.removeEventListener?.('chargingchange', onBatteryChange);
  };
}
