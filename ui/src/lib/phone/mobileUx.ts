// Pure mobile UX & reliability controllers for Pass 5 (OT-36.04, 05, 11, 12, 13, 14, 22, 23).
// Plain-Node importable so every behavior and reconnect edge case is unit-tested directly.

import { safeJsonParseObject } from '../safeJson.ts';
import { trimUtf8Bytes, utf8ByteLength } from '../phonePair.ts';
import {
  formatMachineActionBadge,
  type MachineIdentity,
  type RemoteActionGuard,
} from '../remoteComputer.ts';

// ---- OT-36.04: Machine name beside sensitive mobile actions ---------------

export interface SensitiveActionBinding {
  actionLabel: string;
  machineName: string;
  shortFingerprint: string | null;
  ariaLabel: string;
  machineId: string;
  origin: string;
  blockedByReconnect: boolean;
  warning: string | null;
}

export function bindSensitiveMobileAction(
  identity: MachineIdentity,
  actionLabel: string,
  guard?: Pick<RemoteActionGuard, 'requiresReselection' | 'mismatchWarning'> | null,
): SensitiveActionBinding {
  const badge = formatMachineActionBadge(identity);
  const blocked = Boolean(guard?.requiresReselection);
  return {
    actionLabel,
    machineName: badge.machineName,
    shortFingerprint: badge.shortFp,
    ariaLabel: `${actionLabel} on ${badge.machineName}${badge.shortFp ? ` (SHA-256 ${badge.shortFp})` : ''}`,
    machineId: identity.machineId,
    origin: identity.origin,
    blockedByReconnect: blocked,
    warning: blocked ? (guard?.mismatchWarning ?? 'Reselect the computer before continuing.') : null,
  };
}

// ---- OT-36.05: Distinguish asleep vs unreachable paired Mac ---------------

export type MacReachabilityKind = 'online' | 'likely_asleep' | 'unreachable' | 'tailscale_offline' | 'unknown';

export interface MacReachabilityReport {
  kind: MacReachabilityKind;
  distinguishable: boolean;
  title: string;
  explanation: string;
  remediation: string;
  machineName: string | null;
  lastSeenAt: string | null;
}

export function classifyMacReachability(input: {
  tailscaleLoggedIn?: boolean | null;
  hasVerifiedPeerFacts?: boolean;
  peerOnline?: boolean | null;
  inNetworkMap?: boolean | null;
  machineName?: string | null;
  lastSeenAt?: string | null;
  offlineForSecs?: number | null;
  networkError?: string | null;
}): MacReachabilityReport {
  const name = input.machineName?.trim() || 'Paired Mac';
  if (input.tailscaleLoggedIn === false) {
    return {
      kind: 'tailscale_offline',
      distinguishable: true,
      title: 'Tailscale is disconnected',
      explanation: 'Tailscale isn’t signed in or connected, so Otto can’t reach the paired Mac.',
      remediation: 'Open Tailscale, connect to the same tailnet, then retry.',
      machineName: input.machineName ?? null,
      lastSeenAt: input.lastSeenAt ?? null,
    };
  }
  const hasPeerFacts = input.hasVerifiedPeerFacts ?? (typeof input.peerOnline === 'boolean' || typeof input.inNetworkMap === 'boolean');
  if (!hasPeerFacts) {
    const err = input.networkError?.trim();
    return {
      kind: 'unknown',
      distinguishable: false,
      title: `Can’t confirm whether ${name} is asleep or offline`,
      explanation: err
        ? `No verified tailnet status is available right now (${err}), so Otto can’t tell whether ${name} is asleep or this phone lost connectivity.`
        : `No verified tailnet status is available right now, so Otto can’t tell whether ${name} is asleep or this phone lost connectivity.`,
      remediation: 'Check this phone’s connection and Tailscale, then tap Reconnect now — your pending state stays intact.',
      machineName: name,
      lastSeenAt: input.lastSeenAt ?? null,
    };
  }
  if (input.peerOnline === true) {
    return {
      kind: 'online',
      distinguishable: true,
      title: `${name} is online`,
      explanation: 'The paired Mac is online and reachable over your private tailnet.',
      remediation: 'No action needed.',
      machineName: name,
      lastSeenAt: input.lastSeenAt ?? null,
    };
  }
  const err = input.networkError?.trim() ?? '';
  const hardNetError = /dns|refused|certificate|reset|nxdomain/i.test(err);
  const recentOffline = typeof input.offlineForSecs === 'number' && input.offlineForSecs >= 0 && input.offlineForSecs <= 86_400;
  if (input.inNetworkMap === true && !hardNetError && (recentOffline || Boolean(input.lastSeenAt))) {
    return {
      kind: 'likely_asleep',
      distinguishable: true,
      title: `${name} appears to be asleep`,
      explanation: `${name} is still registered on your tailnet but went idle recently — consistent with macOS sleep or a closed lid.`,
      remediation: 'Wake the Mac (or turn on Keep Awake in Otto Settings on that Mac). Pending actions stay safely paused until you confirm.',
      machineName: name,
      lastSeenAt: input.lastSeenAt ?? null,
    };
  }
  return {
    kind: 'unreachable',
    distinguishable: Boolean(err || input.inNetworkMap === false || typeof input.offlineForSecs === 'number'),
    title: `${name} is unreachable`,
    explanation: err
      ? `${name} is offline on the tailnet (${err}) — this points to a network, Tailscale, or daemon issue rather than brief sleep.`
      : `${name} isn’t advertising on your tailnet. It may be powered off, offline, or signed out of Tailscale.`,
    remediation: 'Check that the Mac is powered on, connected to the internet, and running Tailscale and Otto.',
    machineName: name,
    lastSeenAt: input.lastSeenAt ?? null,
  };
}

// ---- OT-36.11: Preserve mobile reading position after rotation ------------

export interface ReadingAnchor {
  anchorId: string | null;
  anchorOffsetPx: number;
  scrollRatio: number;
  scrollTop: number;
  viewportWidth: number;
  viewportHeight: number;
}

export interface ScrollableReadingHost {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
  viewportWidth: number;
  viewportHeight: number;
  findTopAnchor?: () => { id: string; offsetPx: number } | null;
  resolveAnchorTop?: (id: string) => number | null;
}

export interface RotationReadingPreserver {
  readonly snapshot: ReadingAnchor | null;
  capture(host: ScrollableReadingHost): ReadingAnchor;
  restore(host: ScrollableReadingHost): number;
  clear(): void;
}

export function createRotationReadingPreserver(): RotationReadingPreserver {
  let snapshot: ReadingAnchor | null = null;
  return {
    get snapshot() { return snapshot; },
    capture(host: ScrollableReadingHost): ReadingAnchor {
      const maxScroll = Math.max(1, host.scrollHeight - host.clientHeight);
      const anchor = host.findTopAnchor?.() ?? null;
      snapshot = {
        anchorId: anchor?.id ?? null,
        anchorOffsetPx: anchor?.offsetPx ?? 0,
        scrollRatio: Math.min(1, Math.max(0, host.scrollTop / maxScroll)),
        scrollTop: Math.max(0, host.scrollTop),
        viewportWidth: host.viewportWidth,
        viewportHeight: host.viewportHeight,
      };
      return snapshot;
    },
    restore(host: ScrollableReadingHost): number {
      if (!snapshot) return host.scrollTop;
      const snap = snapshot;
      // OT-36.11: consume the rotation snapshot once after reflow so later
      // keyboard or browser resizes preserve the user's new reading position.
      snapshot = null;
      const maxScroll = Math.max(0, host.scrollHeight - host.clientHeight);
      if (snap.anchorId && host.resolveAnchorTop) {
        const anchorTop = host.resolveAnchorTop(snap.anchorId);
        if (typeof anchorTop === 'number' && Number.isFinite(anchorTop)) {
          const next = Math.min(maxScroll, Math.max(0, Math.round(anchorTop + snap.anchorOffsetPx)));
          host.scrollTop = next;
          return next;
        }
      }
      const next = Math.min(maxScroll, Math.max(0, Math.round(snap.scrollRatio * maxScroll)));
      host.scrollTop = next;
      return next;
    },
    clear(): void {
      snapshot = null;
    },
  };
}

// ---- OT-36.12: Keep multiline composers visible above software keyboard ---

export interface KeyboardViewportMetrics {
  layoutViewportHeight: number;
  visualViewportHeight: number;
  visualViewportOffsetTop: number;
  safeAreaBottomPx?: number;
}

export interface ComposerKeyboardLayout {
  keyboardOpen: boolean;
  keyboardInsetPx: number;
  visibleHeightPx: number;
  composerMaxHeightPx: number;
  stickyBottomOffsetPx: number;
  controlsReachable: boolean;
}

export function computeKeyboardComposerLayout(
  metrics: KeyboardViewportMetrics,
  opts: { headerReservePx?: number; actionRowPx?: number; minComposerPx?: number; maxComposerPx?: number } = {},
): ComposerKeyboardLayout {
  const headerReserve = opts.headerReservePx ?? 56;
  const actionRow = opts.actionRowPx ?? 48;
  const minComposer = opts.minComposerPx ?? 64;
  const maxComposer = opts.maxComposerPx ?? 220;
  const safeBottom = Math.max(0, metrics.safeAreaBottomPx ?? 0);
  const rawInset = Math.max(
    0,
    Math.round(metrics.layoutViewportHeight - metrics.visualViewportHeight - metrics.visualViewportOffsetTop),
  );
  const keyboardOpen = rawInset >= 100;
  const keyboardInsetPx = keyboardOpen ? rawInset : 0;
  const visibleHeightPx = Math.max(120, Math.round(metrics.visualViewportHeight));
  const availableForComposer = Math.max(minComposer, visibleHeightPx - headerReserve - actionRow - 16);
  const composerMaxHeightPx = Math.min(maxComposer, availableForComposer);
  return {
    keyboardOpen,
    keyboardInsetPx,
    visibleHeightPx,
    composerMaxHeightPx,
    stickyBottomOffsetPx: keyboardOpen ? keyboardInsetPx : safeBottom,
    controlsReachable: visibleHeightPx >= actionRow + minComposer,
  };
}

// ---- OT-36.13: Deliberate hold gesture for high-impact touch actions ------

export type HoldGesturePhase = 'idle' | 'holding' | 'committed' | 'cancelled' | 'blocked_reconnect';

export interface HoldGestureState {
  phase: HoldGesturePhase;
  progress: number;
  idempotencyKey: string;
  fireCount: number;
  reason: string | null;
}

export interface HoldActionController {
  readonly state: HoldGestureState;
  start(pos: { x: number; y: number; nowMs?: number }): boolean;
  move(pos: { x: number; y: number; nowMs?: number }): HoldGestureState;
  tick(nowMs: number): HoldGestureState;
  release(nowMs?: number): HoldGestureState;
  abortOnReconnect(reason?: string): HoldGestureState;
  reset(nextIdempotencyKey: string): HoldGestureState;
}

export function createHoldActionController(opts: {
  holdMs?: number;
  moveCancelPx?: number;
  idempotencyKey: string;
  onCommit: (idempotencyKey: string) => void;
  onCancel?: (reason: string) => void;
}): HoldActionController {
  const holdMs = Math.max(300, opts.holdMs ?? 800);
  const moveCancelPx = Math.max(6, opts.moveCancelPx ?? 14);
  let startX = 0;
  let startY = 0;
  let startedAt = 0;
  let committedKey: string | null = null;
  let state: HoldGestureState = {
    phase: 'idle',
    progress: 0,
    idempotencyKey: opts.idempotencyKey,
    fireCount: 0,
    reason: null,
  };

  function cancel(reason: string, phase: HoldGesturePhase = 'cancelled'): HoldGestureState {
    if (state.phase === 'committed') return state;
    state = { ...state, phase, progress: 0, reason };
    opts.onCancel?.(reason);
    return state;
  }

  return {
    get state() { return { ...state }; },
    start(pos): boolean {
      if (state.phase === 'committed' || committedKey === state.idempotencyKey) return false;
      startX = pos.x;
      startY = pos.y;
      startedAt = pos.nowMs ?? Date.now();
      state = { ...state, phase: 'holding', progress: 0, reason: null };
      return true;
    },
    move(pos): HoldGestureState {
      if (state.phase !== 'holding') return { ...state };
      const dist = Math.hypot(pos.x - startX, pos.y - startY);
      if (dist > moveCancelPx) return cancel('Finger moved off the control — hold canceled.');
      if (typeof pos.nowMs === 'number') return this.tick(pos.nowMs);
      return { ...state };
    },
    tick(nowMs): HoldGestureState {
      if (state.phase !== 'holding') return { ...state };
      const elapsed = Math.max(0, nowMs - startedAt);
      const progress = Math.min(1, elapsed / holdMs);
      if (progress >= 1) {
        if (committedKey === state.idempotencyKey) return { ...state };
        committedKey = state.idempotencyKey;
        state = { ...state, phase: 'committed', progress: 1, fireCount: state.fireCount + 1, reason: null };
        opts.onCommit(state.idempotencyKey);
        return { ...state };
      }
      state = { ...state, progress };
      return { ...state };
    },
    release(nowMs): HoldGestureState {
      if (state.phase !== 'holding') return { ...state };
      if (typeof nowMs === 'number' && nowMs - startedAt >= holdMs) return this.tick(nowMs);
      return cancel('Released before hold completed — no action was sent.');
    },
    abortOnReconnect(reason = 'Connection interrupted during hold — action paused and not repeated.'): HoldGestureState {
      return cancel(reason, 'blocked_reconnect');
    },
    reset(nextIdempotencyKey: string): HoldGestureState {
      if (nextIdempotencyKey === committedKey) return { ...state };
      state = { phase: 'idle', progress: 0, idempotencyKey: nextIdempotencyKey, fireCount: 0, reason: null };
      return { ...state };
    },
  };
}

// ---- OT-36.14: Compact change excerpt inside mobile approvals -------------

export interface CompactChangeFile {
  path: string;
  additions: number;
  deletions: number;
}

export interface CompactChangeExcerpt {
  files: CompactChangeFile[];
  totalAdditions: number;
  totalDeletions: number;
  excerpt: string;
  shownLines: number;
  omittedLines: number;
  byteLen: number;
  fullBytes: number;
  truncated: boolean;
}

export function buildCompactChangeExcerpt(
  diff: string,
  opts: { maxBytes?: number; maxLines?: number } = {},
): CompactChangeExcerpt {
  const maxBytes = Math.min(32_768, Math.max(256, opts.maxBytes ?? 4_096));
  const maxLines = Math.min(200, Math.max(4, opts.maxLines ?? 24));
  const fullBytes = utf8ByteLength(diff);
  const rawLines = diff ? diff.split(/\r?\n/) : [];
  const files: CompactChangeFile[] = [];
  let current: CompactChangeFile | null = null;
  let totalAdditions = 0;
  let totalDeletions = 0;
  const shown: string[] = [];
  let usedBytes = 0;
  let truncated = false;

  for (const line of rawLines) {
    if (line.startsWith('+++ b/')) {
      const nextPath = line.slice(6).trim();
      if (!current || current.path !== nextPath) {
        if (current) files.push(current);
        current = { path: nextPath, additions: 0, deletions: 0 };
      }
    } else if (line.startsWith('diff --git a/')) {
      const idx = line.indexOf(' b/');
      if (idx > 0) {
        const nextPath = line.slice(idx + 3).trim();
        if (current) files.push(current);
        current = { path: nextPath, additions: 0, deletions: 0 };
      }
    } else if (line.startsWith('+') && !line.startsWith('+++')) {
      totalAdditions++;
      if (current) current.additions++;
    } else if (line.startsWith('-') && !line.startsWith('---')) {
      totalDeletions++;
      if (current) current.deletions++;
    }

    if (shown.length < maxLines) {
      const sep = shown.length > 0 ? 1 : 0;
      const lineBytes = utf8ByteLength(line);
      if (usedBytes + sep + lineBytes <= maxBytes) {
        shown.push(line);
        usedBytes += sep + lineBytes;
      } else {
        const rem = maxBytes - usedBytes - sep;
        if (rem >= 16) {
          const part = trimUtf8Bytes(line, rem).text;
          shown.push(part);
          usedBytes += sep + utf8ByteLength(part);
        }
        truncated = true;
      }
    } else {
      truncated = true;
    }
  }
  if (current) files.push(current);

  const excerpt = shown.join('\n');
  const omittedLines = Math.max(0, rawLines.length - shown.length);
  const byteLen = utf8ByteLength(excerpt);
  return {
    files,
    totalAdditions,
    totalDeletions,
    excerpt,
    shownLines: shown.length,
    omittedLines,
    byteLen,
    fullBytes,
    truncated: truncated || omittedLines > 0 || byteLen < fullBytes,
  };
}

// ---- OT-36.22: Show whether local edits are saved before PWA replacement --

export interface LocalEditStatus {
  id: string;
  label: string;
  saved: boolean;
  savedAtMs: number | null;
}

export interface PwaReplacementSafety {
  safeToReplace: boolean;
  savedCount: number;
  unsavedCount: number;
  unsavedLabels: string[];
  badgeLabel: string;
  summary: string;
}

/** Collect real local draft & in-progress upload records from storage / live state (OT-36.22). */
export function collectPendingLocalEdits(opts: {
  storage?: Pick<Storage, 'length' | 'key' | 'getItem'> | null;
  extraEdits?: readonly LocalEditStatus[];
} = {}): LocalEditStatus[] {
  const out: LocalEditStatus[] = [];
  const seen = new Set<string>();
  const add = (item: LocalEditStatus): void => {
    if (seen.has(item.id)) return;
    seen.add(item.id);
    out.push(item);
  };
  for (const e of opts.extraEdits ?? []) add(e);
  try {
    const st = opts.storage !== undefined
      ? opts.storage
      : (typeof sessionStorage !== 'undefined' ? sessionStorage : null);
    if (!st) return out;
    for (let i = 0; i < st.length; i++) {
      const k = st.key(i);
      if (!k) continue;
      const upload = k.startsWith('otto_phone_upload:');
      if (!upload && !k.startsWith('otto_draft:') && !k.startsWith('otto_phone_draft:')) continue;
      const raw = st.getItem(k);
      if (!raw?.trim()) continue;
      const parsed = safeJsonParseObject<Record<string, unknown> | null>(raw, null);
      const label = typeof parsed?.label === 'string' ? parsed.label.trim() : '';
      // An unreadable record is not proof of a successful save. Never expose
      // a draft body or the private identifiers in its storage key.
      const saved = typeof parsed?.saved === 'boolean' ? parsed.saved
        : upload ? parsed?.status === 'completed'
        : typeof parsed?.text === 'string' && !parsed.text.trim();
      add({
        id: k,
        label: label || (upload ? 'Phone upload' : 'Local draft'),
        saved,
        savedAtMs: typeof parsed?.savedAtMs === 'number' ? parsed.savedAtMs : null,
      });
    }
  } catch {
    add({ id: 'storage', label: 'Local drafts unavailable', saved: false, savedAtMs: null });
  }
  return out;
}

export function evaluatePwaReplacementSafety(edits: readonly LocalEditStatus[]): PwaReplacementSafety {
  const unsaved = edits.filter((e) => !e.saved);
  const savedCount = edits.length - unsaved.length;
  if (unsaved.length === 0) {
    return {
      safeToReplace: true,
      savedCount,
      unsavedCount: 0,
      unsavedLabels: [],
      badgeLabel: 'All local edits saved',
      summary: edits.length === 0
        ? 'No unsaved local edits. Safe to reload into the updated app.'
        : 'All local edits are saved. Safe to replace and reload the app.',
    };
  }
  const labels = unsaved.map((e) => e.label);
  return {
    safeToReplace: false,
    savedCount,
    unsavedCount: unsaved.length,
    unsavedLabels: labels,
    badgeLabel: `${unsaved.length} unsaved`,
    summary: `Unsaved local work (${labels.slice(0, 3).join(', ')}). Save before replacing the app so your draft isn’t lost.`,
  };
}

// ---- OT-36.23: Resolve failed QR pairing by identifying the failing stage -

export type QrPairingStageId = 'tailnet' | 'claim' | 'approval' | 'collect';

export interface QrPairingStageStep {
  id: QrPairingStageId;
  number: 1 | 2 | 3 | 4;
  label: string;
  status: 'done' | 'active' | 'failed' | 'pending';
}

export interface QrPairingDiagnosis {
  failedStage: QrPairingStageId;
  stageNumber: 1 | 2 | 3 | 4;
  stageLabel: string;
  cause: string;
  recovery: string;
  preservesPendingState: boolean;
  steps: QrPairingStageStep[];
}

export function diagnoseQrPairingFailure(input: {
  phase: 'claiming' | 'waiting' | 'approved' | 'denied' | 'expired' | 'not-tailnet' | 'invalid' | 'throttled' | 'error';
  httpStatus?: number | null;
  hasCode: boolean;
  hasPollSecret: boolean;
  /** Separate stage record preserved even after credentials are cleared (OT-36.23). */
  failedStage?: QrPairingStageId | null;
  /** Whether a poll secret was held at the time of failure, before `persist(null)`. */
  hadPollSecret?: boolean;
  reconnecting?: boolean;
  detail?: string;
}): QrPairingDiagnosis {
  const buildSteps = (failed: QrPairingStageId): QrPairingStageStep[] => {
    const order: { id: QrPairingStageId; number: 1 | 2 | 3 | 4; label: string }[] = [
      { id: 'tailnet', number: 1, label: 'Tailnet reach' },
      { id: 'claim', number: 2, label: 'Claim QR code' },
      { id: 'approval', number: 3, label: 'Mac approval' },
      { id: 'collect', number: 4, label: 'Sign in' },
    ];
    const failIdx = order.findIndex((o) => o.id === failed);
    return order.map((o, idx) => ({
      ...o,
      status: idx < failIdx ? 'done' : idx === failIdx ? 'failed' : 'pending',
    }));
  };

  const hadPoll = Boolean(input.hasPollSecret || input.hadPollSecret);

  if (input.phase === 'not-tailnet' || input.httpStatus === 403 || input.failedStage === 'tailnet') {
    return {
      failedStage: 'tailnet',
      stageNumber: 1,
      stageLabel: 'Tailnet reach',
      cause: 'This phone didn’t connect over your private Tailscale network.',
      recovery: 'Open Tailscale, connect to the same tailnet as your Mac, then tap Try again.',
      preservesPendingState: true,
      steps: buildSteps('tailnet'),
    };
  }
  if (input.phase === 'denied') {
    return {
      failedStage: 'approval',
      stageNumber: 3,
      stageLabel: 'Mac approval',
      cause: 'The pairing request was denied on the Mac.',
      recovery: 'Start a new pairing on your Mac and choose Approve after matching the 6-digit code.',
      preservesPendingState: false,
      steps: buildSteps('approval'),
    };
  }
  if (input.phase === 'expired' && (hadPoll || input.failedStage === 'approval')) {
    return {
      failedStage: 'approval',
      stageNumber: 3,
      stageLabel: 'Mac approval',
      cause: 'The 2-minute approval window ended before the Mac confirmed.',
      recovery: 'Create a new QR code on your Mac and approve within 2 minutes.',
      preservesPendingState: false,
      steps: buildSteps('approval'),
    };
  }
  if (input.phase === 'invalid' || (!hadPoll && (input.httpStatus === 404 || input.httpStatus === 409 || input.httpStatus === 410))) {
    return {
      failedStage: 'claim',
      stageNumber: 2,
      stageLabel: 'Claim QR code',
      cause: 'This one-time pairing code is invalid, already used, or expired.',
      recovery: 'Create a fresh QR code in Settings → Phone access on your Mac and scan it once.',
      preservesPendingState: false,
      steps: buildSteps('claim'),
    };
  }
  if (hadPoll || input.failedStage === 'collect') {
    return {
      failedStage: 'collect',
      stageNumber: 4,
      stageLabel: 'Sign in',
      cause: input.detail?.trim() || 'Connection dropped while collecting the approved device token.',
      recovery: 'Tap Reconnect now — your pairing handle is preserved so approval won’t be repeated.',
      preservesPendingState: true,
      steps: buildSteps('collect'),
    };
  }
  return {
    failedStage: 'claim',
    stageNumber: 2,
    stageLabel: 'Claim QR code',
    cause: input.detail?.trim() || 'Couldn’t reach your Mac to claim the pairing code.',
    recovery: 'Confirm your Mac is awake on Tailscale, then tap Try again (your QR code is preserved).',
    preservesPendingState: true,
    steps: buildSteps('claim'),
  };
}
