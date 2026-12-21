import type { HandoffBinding, PairStorage } from '../phonePair.ts';

// ---- Weak-network triage transfer budget (OT-36.03) ----------------------

/** Hard weak-network initial triage cap: 250 KB (250,000 bytes). */
export const TRIAGE_BUDGET_BYTES = 250_000;
export const COMPACT_DIFF_MAX_BYTES = 32_768;
export const COMPACT_LOG_MAX_BYTES = 24_576;
export const COMPACT_LIST_MAX_ITEMS = 12;

export type TriagePreference = 'auto' | 'compact' | 'full';
export type TriageMode = 'compact' | 'full';

export interface NetworkConnectionLike {
  saveData?: boolean;
  effectiveType?: string;
  downlink?: number;
}

export interface TriageEvidenceItem {
  kind: 'diff' | 'log' | 'summary' | string;
  title: string;
  summary: string;
  excerpt: string;
  byteLen: number;
  fullBytes: number;
  truncated: boolean;
}

export interface TriageDecisionItem {
  id: string;
  title: string;
  prompt: string;
  binding: HandoffBinding;
  requiredEvidence: TriageEvidenceItem[];
}

export interface TriageHistoryItem {
  id: string;
  summary: string;
  body: string;
}

export interface TriageBundleResult {
  mode: TriageMode;
  budgetBytes: number;
  transferredBytes: number;
  remainingBudgetBytes: number;
  decisions: TriageDecisionItem[];
  history: TriageHistoryItem[];
  deferredDecisionsCount: number;
  deferredHistoryCount: number;
  deferredBytes: number;
  canLoadFullDetails: boolean;
}

export interface BoundFetchParams {
  mode: TriageMode;
  limit: number;
  maxBytes: number;
  includeHistory: boolean;
}

const TRIAGE_PREF_KEY = 'otto_phone_triage_mode';
const utf8Encoder = typeof TextEncoder !== 'undefined' ? new TextEncoder() : null;

export function utf8ByteLength(text: string): number {
  if (utf8Encoder) return utf8Encoder.encode(text).byteLength;
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i++;
    } else bytes += 3;
  }
  return bytes;
}

/** Trim `input` to at most `maxBytes` UTF-8 bytes without splitting surrogate pairs. */
export function trimUtf8Bytes(input: string, maxBytes: number): { text: string; truncated: boolean } {
  if (utf8ByteLength(input) <= maxBytes) return { text: input, truncated: false };
  let bytes = 0;
  let out = '';
  for (const ch of input) {
    const len = utf8ByteLength(ch);
    if (bytes + len > maxBytes) break;
    out += ch;
    bytes += len;
  }
  return { text: out, truncated: true };
}

/** Detect weak/metered mobile networks from NetworkInformation when available. */
export function detectWeakNetwork(conn?: NetworkConnectionLike | null): boolean {
  const info = conn !== undefined
    ? conn
    : (typeof navigator !== 'undefined' ? (navigator as Navigator & { connection?: NetworkConnectionLike }).connection : null);
  if (!info) return false;
  if (info.saveData === true) return true;
  if (info.effectiveType && ['slow-2g', '2g', '3g'].includes(info.effectiveType.toLowerCase())) return true;
  if (typeof info.downlink === 'number' && Number.isFinite(info.downlink) && info.downlink > 0 && info.downlink < 1.5) return true;
  return false;
}

export function resolveTriageMode(pref: TriagePreference, conn?: NetworkConnectionLike | null): TriageMode {
  if (pref === 'compact') return 'compact';
  if (pref === 'full') return 'full';
  return detectWeakNetwork(conn) ? 'compact' : 'full';
}

export function loadTriagePref(s?: PairStorage | null): TriagePreference {
  try {
    const st = s !== undefined ? s : (typeof localStorage !== 'undefined' ? localStorage : null);
    const v = st?.getItem(TRIAGE_PREF_KEY);
    if (v === 'auto' || v === 'compact' || v === 'full') return v;
  } catch { /* ignore */ }
  return 'auto';
}

export function saveTriagePref(pref: TriagePreference, s?: PairStorage | null): void {
  try {
    const st = s !== undefined ? s : (typeof localStorage !== 'undefined' ? localStorage : null);
    st?.setItem(TRIAGE_PREF_KEY, pref);
  } catch { /* ignore */ }
}

/** Client-side transfer-budget tracker enforcing the 250 KB weak-network triage cap. */
export interface TransferBudgetTracker {
  readonly budgetBytes: number;
  usedBytes: number;
  deferredBytes: number;
  mode: TriageMode;
  fullDetailsOptedIn: boolean;
  canFetch(estimatedBytes: number, priority: 'decision' | 'evidence' | 'history'): boolean;
  recordTransfer(bytes: number, label?: string): { usedBytes: number; remainingBytes: number; overBudget: boolean; percentUsed: number };
  recordDeferred(bytes: number): void;
  boundFetchParams(kind: 'list' | 'diff' | 'log' | 'history'): BoundFetchParams;
  optInFullDetails(): void;
  reset(mode?: TriageMode): void;
}

export function createTransferBudgetTracker(opts: { budgetBytes?: number; mode?: TriageMode } = {}): TransferBudgetTracker {
  const budgetBytes = Math.max(16_384, opts.budgetBytes ?? TRIAGE_BUDGET_BYTES);
  const state = {
    budgetBytes,
    usedBytes: 0,
    deferredBytes: 0,
    mode: (opts.mode ?? 'compact') as TriageMode,
    fullDetailsOptedIn: opts.mode === 'full',
    canFetch(estimatedBytes: number, priority: 'decision' | 'evidence' | 'history'): boolean {
      if (this.fullDetailsOptedIn || this.mode === 'full') return true;
      if (priority === 'history') return false;
      return this.usedBytes + Math.max(0, estimatedBytes) <= this.budgetBytes;
    },
    recordTransfer(bytes: number): { usedBytes: number; remainingBytes: number; overBudget: boolean; percentUsed: number } {
      this.usedBytes += Math.max(0, Math.floor(bytes));
      const remainingBytes = Math.max(0, this.budgetBytes - this.usedBytes);
      return {
        usedBytes: this.usedBytes,
        remainingBytes,
        overBudget: this.usedBytes > this.budgetBytes,
        percentUsed: Math.min(100, Math.round((this.usedBytes / this.budgetBytes) * 100)),
      };
    },
    recordDeferred(bytes: number): void {
      this.deferredBytes += Math.max(0, Math.floor(bytes));
    },
    boundFetchParams(kind: 'list' | 'diff' | 'log' | 'history'): BoundFetchParams {
      if (this.fullDetailsOptedIn || this.mode === 'full') {
        return { mode: 'full', limit: 200, maxBytes: 2_000_000, includeHistory: true };
      }
      const remaining = Math.max(0, this.budgetBytes - this.usedBytes);
      if (kind === 'diff') return { mode: 'compact', limit: COMPACT_LIST_MAX_ITEMS, maxBytes: Math.min(COMPACT_DIFF_MAX_BYTES, remaining), includeHistory: false };
      if (kind === 'log') return { mode: 'compact', limit: COMPACT_LIST_MAX_ITEMS, maxBytes: Math.min(COMPACT_LOG_MAX_BYTES, remaining), includeHistory: false };
      if (kind === 'history') return { mode: 'compact', limit: 0, maxBytes: 0, includeHistory: false };
      return { mode: 'compact', limit: COMPACT_LIST_MAX_ITEMS, maxBytes: Math.min(COMPACT_DIFF_MAX_BYTES, remaining), includeHistory: false };
    },
    optInFullDetails(): void {
      this.fullDetailsOptedIn = true;
      this.mode = 'full';
    },
    reset(nextMode?: TriageMode): void {
      this.usedBytes = 0;
      this.deferredBytes = 0;
      if (nextMode) {
        this.mode = nextMode;
        this.fullDetailsOptedIn = nextMode === 'full';
      }
    },
  };
  return state;
}

/** Pack pending decisions + required evidence within `budgetBytes` (default 250 KB) before loading older history. */
export function packClientTriageBundle(
  decisions: readonly TriageDecisionItem[],
  history: readonly TriageHistoryItem[],
  opts: { budgetBytes?: number; mode?: TriageMode; includeHistory?: boolean } = {},
): TriageBundleResult {
  const budgetBytes = Math.max(16_384, opts.budgetBytes ?? TRIAGE_BUDGET_BYTES);
  const mode: TriageMode = opts.mode ?? 'compact';
  const includeHistory = opts.includeHistory ?? mode === 'full';
  const ENVELOPE_SLACK = 192;

  const out: TriageBundleResult = {
    mode,
    budgetBytes,
    transferredBytes: 0,
    remainingBudgetBytes: budgetBytes,
    decisions: [],
    history: [],
    deferredDecisionsCount: 0,
    deferredHistoryCount: 0,
    deferredBytes: 0,
    canLoadFullDetails: false,
  };
  let anyTruncated = false;

  const sizeOf = (v: unknown): number => utf8ByteLength(JSON.stringify(v));
  const listCap = mode === 'compact' ? COMPACT_LIST_MAX_ITEMS : Infinity;

  for (let i = 0; i < decisions.length; i++) {
    const src = decisions[i];
    if (i >= listCap) {
      out.deferredDecisionsCount++;
      out.deferredBytes += sizeOf(src);
      continue;
    }
    const copy: TriageDecisionItem = {
      ...src,
      requiredEvidence: src.requiredEvidence.map((ev) => ({ ...ev })),
    };
    if (mode === 'compact') {
      const trimField = (val: string, cap: number): string => {
        const res = trimUtf8Bytes(val, cap);
        if (res.truncated) {
          out.deferredBytes += Math.max(0, utf8ByteLength(val) - utf8ByteLength(res.text));
          anyTruncated = true;
        }
        return res.text;
      };
      copy.id = trimField(copy.id, 128);
      copy.title = trimField(copy.title, 512);
      copy.prompt = trimField(copy.prompt, 4096);
      const avail = Math.max(0, budgetBytes - sizeOf(out) - ENVELOPE_SLACK);
      const fairShare = Math.floor(Math.max(0, avail - 512) / Math.max(1, copy.requiredEvidence.length));
      for (const ev of copy.requiredEvidence) {
        ev.kind = trimField(ev.kind, 32);
        ev.title = trimField(ev.title, 256);
        ev.summary = trimField(ev.summary, 512);
        const rawFull = Math.max(ev.fullBytes || 0, utf8ByteLength(ev.excerpt));
        ev.fullBytes = rawFull;
        const kindCap = ev.kind === 'diff' ? COMPACT_DIFF_MAX_BYTES : COMPACT_LOG_MAX_BYTES;
        const cap = Math.min(kindCap, Math.max(1024, fairShare));
        const { text, truncated } = trimUtf8Bytes(ev.excerpt, cap);
        if (truncated) {
          out.deferredBytes += Math.max(0, rawFull - utf8ByteLength(text));
          ev.excerpt = text;
          ev.truncated = true;
          anyTruncated = true;
        }
        ev.byteLen = utf8ByteLength(ev.excerpt);
      }
    } else {
      for (const ev of copy.requiredEvidence) {
        ev.fullBytes = Math.max(ev.fullBytes || 0, utf8ByteLength(ev.excerpt));
        ev.byteLen = utf8ByteLength(ev.excerpt);
      }
    }
    out.decisions.push(copy);
    if (mode === 'compact' && sizeOf(out) + ENVELOPE_SLACK > budgetBytes) {
      const popped = out.decisions.pop()!;
      if (out.decisions.length === 0) {
        const titleRes = trimUtf8Bytes(popped.title, 256);
        if (titleRes.truncated) {
          out.deferredBytes += Math.max(0, utf8ByteLength(popped.title) - utf8ByteLength(titleRes.text));
          popped.title = titleRes.text;
          anyTruncated = true;
        }
        const promptRes = trimUtf8Bytes(popped.prompt, 512);
        if (promptRes.truncated) {
          out.deferredBytes += Math.max(0, utf8ByteLength(popped.prompt) - utf8ByteLength(promptRes.text));
          popped.prompt = promptRes.text;
          anyTruncated = true;
        }
        for (const ev of popped.requiredEvidence) {
          const { text, truncated } = trimUtf8Bytes(ev.excerpt, 512);
          if (truncated) {
            out.deferredBytes += Math.max(0, ev.fullBytes - utf8ByteLength(text));
            ev.excerpt = text;
            ev.byteLen = utf8ByteLength(text);
            ev.truncated = true;
            anyTruncated = true;
          }
        }
        out.decisions.push(popped);
        while (sizeOf(out) + ENVELOPE_SLACK > budgetBytes && out.decisions[0].requiredEvidence.length > 0) {
          const dropped = out.decisions[0].requiredEvidence.pop()!;
          out.deferredBytes += Math.max(sizeOf(dropped), dropped.fullBytes);
          anyTruncated = true;
        }
        if (sizeOf(out) + ENVELOPE_SLACK > budgetBytes) {
          const over = out.decisions.pop()!;
          out.deferredDecisionsCount++;
          out.deferredBytes += sizeOf(over);
          anyTruncated = true;
        }
      } else {
        out.deferredDecisionsCount++;
        out.deferredBytes += sizeOf(popped);
      }
    }
  }

  for (const h of history) {
    const hSize = sizeOf(h);
    if (mode === 'compact' && (!includeHistory || out.history.length >= COMPACT_LIST_MAX_ITEMS || sizeOf(out) + hSize + ENVELOPE_SLACK > budgetBytes)) {
      out.deferredHistoryCount++;
      out.deferredBytes += hSize;
      continue;
    }
    out.history.push(h);
  }

  out.canLoadFullDetails = anyTruncated || out.deferredDecisionsCount > 0 || out.deferredHistoryCount > 0;
  for (;;) {
    const s1 = sizeOf(out);
    out.transferredBytes = s1;
    out.remainingBudgetBytes = Math.max(0, budgetBytes - s1);
    const s2 = sizeOf(out);
    out.transferredBytes = s2;
    out.remainingBudgetBytes = Math.max(0, budgetBytes - s2);
    if (mode !== 'compact' || s2 <= budgetBytes) break;
    if (out.history.length > 0) {
      const h = out.history.pop()!;
      out.deferredHistoryCount++;
      out.deferredBytes += sizeOf(h);
      out.canLoadFullDetails = true;
    } else if (out.decisions.length > 0) {
      const d = out.decisions.pop()!;
      out.deferredDecisionsCount++;
      out.deferredBytes += sizeOf(d);
      out.canLoadFullDetails = true;
    } else {
      break;
    }
  }
  return out;
}
